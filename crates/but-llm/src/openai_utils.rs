use anyhow::{Context, Result};
use async_openai::{
    Client,
    config::OpenAIConfig,
    error::OpenAIError,
    types::chat::{
        ChatCompletionRequestMessage, ChatCompletionRequestSystemMessage,
        CreateChatCompletionRequestArgs, ResponseFormat, ResponseFormatJsonSchema,
    },
};
use futures::StreamExt;
use schemars::{JsonSchema, schema_for};
use serde::de::DeserializeOwned;

use crate::ChatMessage;

pub trait OpenAIClientProvider {
    fn client(&self) -> Result<Client<OpenAIConfig>>;
}

/// The words the endpoint answered with, when async-openai can only report that the body did
/// not decode: GitButler's proxy answers `{"error": "…"}`, a proxy or WAF in front of it
/// answers with a page, and a failed server error carries that page as its message.
fn readable(err: OpenAIError) -> anyhow::Error {
    #[derive(serde::Deserialize)]
    struct Said {
        error: String,
    }
    let said = match &err {
        OpenAIError::JSONDeserialize(_, body) => match serde_json::from_str(body) {
            Ok(Said { error }) => error,
            Err(_) => body.clone(),
        },
        OpenAIError::ApiError(_) => err.to_string(),
        _ => return err.into(),
    };
    let said = excerpt(&said);
    if said.is_empty() {
        return anyhow::anyhow!("The AI provider answered with nothing");
    }
    anyhow::anyhow!("The AI provider answered: {said}")
}

/// `body` on one line, cut short enough to read in a toast.
fn excerpt(body: &str) -> String {
    const KEPT: usize = 200;
    let one_line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= KEPT {
        return one_line;
    }
    let mut cut: String = one_line.chars().take(KEPT).collect();
    cut.push('…');
    cut
}

impl From<ChatMessage> for ChatCompletionRequestMessage {
    fn from(msg: ChatMessage) -> Self {
        match msg {
            ChatMessage::User(content) => ChatCompletionRequestMessage::User(content.into()),
        }
    }
}

pub fn structured_output_blocking<
    T: serde::Serialize + DeserializeOwned + JsonSchema + std::marker::Send + 'static,
>(
    provider: &impl OpenAIClientProvider,
    system_message: &str,
    chat_messages: Vec<ChatMessage>,
    model: &str,
) -> anyhow::Result<Option<T>> {
    let client = provider.client()?;
    let mut messages: Vec<ChatCompletionRequestMessage> =
        vec![ChatCompletionRequestSystemMessage::from(system_message).into()];
    let model = model.to_string();

    messages.extend(
        chat_messages
            .into_iter()
            .map(ChatCompletionRequestMessage::from)
            .collect::<Vec<_>>(),
    );

    std::thread::spawn(move || {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(structured_output::<T>(&client, messages, model))
    })
    .join()
    .unwrap()
}

pub fn response_blocking(
    provider: &impl OpenAIClientProvider,
    system_message: &str,
    chat_messages: Vec<ChatMessage>,
    model: &str,
) -> anyhow::Result<Option<String>> {
    let mut messages: Vec<ChatCompletionRequestMessage> =
        vec![ChatCompletionRequestSystemMessage::from(system_message).into()];

    messages.extend(
        chat_messages
            .into_iter()
            .map(ChatCompletionRequestMessage::from)
            .collect::<Vec<_>>(),
    );

    let client = provider.client()?;
    let messages_owned = messages.clone();
    let model = model.to_string();

    std::thread::spawn(move || {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(response(&client, messages_owned, model))
    })
    .join()
    .unwrap()
}

pub fn stream_response_blocking(
    provider: &impl OpenAIClientProvider,
    system_message: &str,
    chat_messages: Vec<ChatMessage>,
    model: &str,
    on_token: impl Fn(&str) + Send + Sync + 'static,
) -> anyhow::Result<Option<String>> {
    let mut messages: Vec<ChatCompletionRequestMessage> =
        vec![ChatCompletionRequestSystemMessage::from(system_message).into()];

    messages.extend(
        chat_messages
            .into_iter()
            .map(ChatCompletionRequestMessage::from)
            .collect::<Vec<_>>(),
    );

    let client = provider.client()?;
    let messages_owned = messages.clone();
    let model = model.to_string();

    std::thread::spawn(move || {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(stream_response(&client, messages_owned, model, on_token))
    })
    .join()
    .unwrap()
}

async fn structured_output<T: serde::Serialize + DeserializeOwned + JsonSchema>(
    client: &Client<OpenAIConfig>,
    messages: Vec<ChatCompletionRequestMessage>,
    model: String,
) -> anyhow::Result<Option<T>> {
    let schema = schema_for!(T);
    let mut schema_value = serde_json::to_value(&schema)?;
    make_schema_strict(&mut schema_value);
    // `strict` makes OpenAI constrain the output to the schema. Without it the
    // schema is only advisory, and models occasionally answer with the schema
    // document itself instead of an instance of it.
    let response_format = ResponseFormat::JsonSchema {
        json_schema: ResponseFormatJsonSchema {
            description: None,
            name: "structured_response".into(),
            schema: Some(schema_value),
            strict: Some(true),
        },
    };

    let request = CreateChatCompletionRequestArgs::default()
        .model(model)
        .messages(messages)
        .response_format(response_format)
        .build()?;

    let response = client.chat().create(request).await.map_err(readable)?;

    for choice in response.choices {
        if let Some(content) = choice.message.content {
            return Ok(Some(serde_json::from_str::<T>(&content)?));
        }
    }

    Ok(None)
}

/// Rewrite a schemars-generated schema to satisfy OpenAI's strict
/// structured-output requirements: every object schema must list all of its
/// properties as required and forbid additional properties, and the `$schema`
/// marker is not part of the accepted vocabulary.
fn make_schema_strict(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.remove("$schema");
            // Emitted by schemars for `#[serde(default)]` fields; not part of
            // the strict-mode vocabulary.
            map.remove("default");
            if let Some(serde_json::Value::Object(properties)) = map.get("properties") {
                let all_properties = properties
                    .keys()
                    .cloned()
                    .map(serde_json::Value::String)
                    .collect();
                map.insert("required".into(), serde_json::Value::Array(all_properties));
                map.insert("additionalProperties".into(), false.into());
            }
            for nested in map.values_mut() {
                make_schema_strict(nested);
            }
        }
        serde_json::Value::Array(items) => {
            for nested in items {
                make_schema_strict(nested);
            }
        }
        _ => {}
    }
}

async fn response(
    client: &Client<OpenAIConfig>,
    messages: Vec<ChatCompletionRequestMessage>,
    model: String,
) -> anyhow::Result<Option<String>> {
    let request = CreateChatCompletionRequestArgs::default()
        .model(model)
        .messages(messages)
        .build()?;

    let response = client.chat().create(request).await.map_err(readable)?;

    for choice in response.choices {
        if let Some(content) = choice.message.content {
            return Ok(Some(content));
        }
    }

    Ok(None)
}

async fn stream_response(
    client: &Client<OpenAIConfig>,
    messages: Vec<ChatCompletionRequestMessage>,
    model: String,
    on_token: impl Fn(&str) + Send + Sync + 'static,
) -> anyhow::Result<Option<String>> {
    let request = CreateChatCompletionRequestArgs::default()
        .model(model)
        .messages(messages.clone())
        .build()?;

    let mut stream = client
        .chat()
        .create_stream(request)
        .await
        .map_err(readable)?;

    let mut response_text: Option<String> = None;

    while let Some(result) = stream.next().await {
        let response =
            (result.map_err(readable)).context("Failed to receive response from OpenAI stream")?;
        if let Some(chat_choice) = response.choices.first()
            && let Some(content) = &chat_choice.delta.content
        {
            if response_text.is_none() {
                response_text = Some(String::new());
            }

            if let Some(text) = response_text.as_mut() {
                text.push_str(content);
            }

            let content_str = content.as_str();
            on_token(content_str);
        }
    }

    Ok(response_text)
}

#[cfg(test)]
mod tests {
    use super::make_schema_strict;
    use serde_json::json;

    #[test]
    fn a_string_error_from_the_proxy_says_its_reason() {
        let body = r#"{"error":"401 Unauthorized"}"#;
        let unread = serde_json::from_str::<async_openai::error::WrappedError>(body)
            .expect_err("async-openai expects an object under `error`");
        let err = super::readable(super::OpenAIError::JSONDeserialize(unread, body.into()));
        assert_eq!(
            err.to_string(),
            "The AI provider answered: 401 Unauthorized",
            "the proxy's reason, not a decoding error"
        );
    }

    #[test]
    fn a_page_instead_of_json_says_what_it_said() {
        let body = "<html>\n<head><title>403 Forbidden</title></head>\n<body>\n<center><h1>403 Forbidden</h1></center>\n</body>\n</html>";
        let unread =
            serde_json::from_str::<serde_json::Value>(body).expect_err("a page is not JSON");
        let err = super::readable(super::OpenAIError::JSONDeserialize(unread, body.into()));
        assert_eq!(
            err.to_string(),
            "The AI provider answered: <html> <head><title>403 Forbidden</title></head> <body> <center><h1>403 Forbidden</h1></center> </body> </html>",
            "the page's own words on one line, not a decoding error"
        );
    }

    #[test]
    fn a_page_too_long_for_a_toast_is_cut_short() {
        let body = "a".repeat(10_000);
        let unread = serde_json::from_str::<serde_json::Value>(&body)
            .expect_err("a run of letters is not JSON");
        let err = super::readable(super::OpenAIError::JSONDeserialize(unread, body));
        let message = err.to_string();
        assert!(message.ends_with('…'), "a cut is visible as one");
        assert_eq!(
            message.chars().count(),
            "The AI provider answered: ".chars().count() + 200 + 1,
            "200 characters of the page, kept whole, then one ellipsis"
        );
    }

    #[test]
    fn a_page_with_wide_characters_is_cut_between_them() {
        let body = "é".repeat(400);
        let unread = serde_json::from_str::<serde_json::Value>(&body)
            .expect_err("a run of letters is not JSON");
        let err = super::readable(super::OpenAIError::JSONDeserialize(unread, body));
        let message = err.to_string();
        assert!(
            !message.contains('\u{fffd}'),
            "a cut inside a two-byte character would show as a replacement character"
        );
        assert_eq!(
            message.chars().count(),
            "The AI provider answered: ".chars().count() + 200 + 1,
            "the cut counts characters, not bytes"
        );
    }

    #[test]
    fn a_server_error_page_is_shown_like_any_other_answer() {
        let body = "<html>\n<head><title>502 Bad Gateway</title></head>\n<body>\n<center><h1>502 Bad Gateway</h1></center>\n</body>\n</html>";
        let err = super::readable(super::OpenAIError::ApiError(
            async_openai::error::ApiError {
                message: body.into(),
                r#type: None,
                param: None,
                code: None,
            },
        ));
        assert_eq!(
            err.to_string(),
            "The AI provider answered: <html> <head><title>502 Bad Gateway</title></head> <body> <center><h1>502 Bad Gateway</h1></center> </body> </html>",
            "async-openai hands a server error's body back verbatim as the message"
        );
    }

    #[test]
    fn other_errors_keep_their_own_words() {
        let err = super::readable(super::OpenAIError::InvalidArgument("no model given".into()));
        assert_eq!(
            err.to_string(),
            "invalid args: no model given",
            "an error that is not the endpoint's answer is passed through"
        );
    }

    #[test]
    fn an_empty_answer_says_it_was_empty() {
        let unread =
            serde_json::from_str::<serde_json::Value>("").expect_err("nothing is not JSON");
        let err = super::readable(super::OpenAIError::JSONDeserialize(unread, String::new()));
        assert_eq!(err.to_string(), "The AI provider answered with nothing");
    }

    #[test]
    fn schemas_are_rewritten_for_strict_mode() {
        let mut schema = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Response",
            "type": "object",
            "properties": {
                "summary": { "type": ["string", "null"], "default": null },
                "items": {
                    "type": "array",
                    "items": { "$ref": "#/$defs/Item" }
                }
            },
            "required": ["items"],
            "$defs": {
                "Item": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" }
                    }
                }
            }
        });
        make_schema_strict(&mut schema);

        assert_eq!(schema.get("$schema"), None);
        assert_eq!(schema["properties"]["summary"].get("default"), None);
        let mut required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        required.sort_unstable();
        assert_eq!(
            required,
            ["items", "summary"],
            "every property must be required, including nullable ones"
        );
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(schema["$defs"]["Item"]["required"], json!(["name"]));
        assert_eq!(
            schema["$defs"]["Item"]["additionalProperties"],
            json!(false)
        );
    }
}
