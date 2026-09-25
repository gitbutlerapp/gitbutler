use std::io::{Read as _, Write as _};
use std::net::TcpListener;

use but_error::AnyhowContextExt as _;
use but_gitlab::{
    GitLabProjectId, GitlabAccountIdentifier, get_gl_user, list_known_gitlab_accounts,
    store_selfhosted_pat,
};
use but_secret::Sensitive;

/// A process-wide in-memory keyring, so a token persisted by one call can be
/// read back by the next. `keyring::mock` keeps data per entry, which cannot.
mod memory_keyring {
    use std::any::Any;
    use std::collections::BTreeMap;
    use std::sync::{LazyLock, Mutex, Once};

    use keyring::credential::{CredentialApi, CredentialBuilderApi};

    static STORE: LazyLock<Mutex<BTreeMap<String, Vec<u8>>>> = LazyLock::new(Default::default);

    struct Entry(String);

    impl CredentialApi for Entry {
        fn set_secret(&self, secret: &[u8]) -> keyring::Result<()> {
            STORE
                .lock()
                .unwrap()
                .insert(self.0.clone(), secret.to_vec());
            Ok(())
        }

        fn get_secret(&self) -> keyring::Result<Vec<u8>> {
            STORE
                .lock()
                .unwrap()
                .get(&self.0)
                .cloned()
                .ok_or(keyring::Error::NoEntry)
        }

        fn delete_credential(&self) -> keyring::Result<()> {
            STORE.lock().unwrap().remove(&self.0);
            Ok(())
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    struct Builder;

    impl CredentialBuilderApi for Builder {
        fn build(
            &self,
            _target: Option<&str>,
            service: &str,
            user: &str,
        ) -> keyring::Result<Box<keyring::Credential>> {
            Ok(Box::new(Entry(format!("{service}\0{user}"))))
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    pub fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| keyring::set_default_credential_builder(Box::new(Builder)));
    }
}

struct MockServer(std::thread::JoinHandle<()>);

impl MockServer {
    fn finish(self) {
        self.0.join().expect("mock server should finish");
    }
}

/// Read one request's headers and return its target (path and query).
fn request_target(stream: &mut impl std::io::Read) -> String {
    let mut request = Vec::new();
    let mut chunk = [0; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).expect("request should be readable");
        assert_ne!(read, 0, "request should include complete HTTP headers");
        request.extend_from_slice(&chunk[..read]);
    }
    let request = String::from_utf8(request).expect("request should be valid UTF-8");
    request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .expect("request should include a target")
        .to_owned()
}

/// Serve `responses` in order, one per connection, to `GET /api/v4/user`.
fn mock_gitlab(responses: Vec<(u16, &'static str)>) -> (String, MockServer) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock server should bind");
    let address = listener
        .local_addr()
        .expect("mock server should have an address");
    let handle = std::thread::spawn(move || {
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().expect("mock server should accept");
            assert_eq!(
                request_target(&mut stream),
                "/api/v4/user",
                "PAT validation should request the authenticated user"
            );
            write!(
                stream,
                "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("mock response should be writable");
        }
    });
    (format!("http://{address}"), MockServer(handle))
}

const ALICE: &str = r#"{"username":"alice","name":"Alice","email":null,"avatar_url":null}"#;
const REJECTED: &str = r#"{"message":"rejected"}"#;

fn mock_tls_failure() -> (String, MockServer) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock server should bind");
    let address = listener
        .local_addr()
        .expect("mock server should have an address");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("mock server should accept");
        let mut client_hello = [0; 1024];
        assert_ne!(
            stream
                .read(&mut client_hello)
                .expect("TLS handshake should be readable"),
            0,
            "client should start a TLS handshake"
        );
        stream
            .write_all(b"not a TLS response")
            .expect("invalid TLS response should be writable");
    });
    (format!("https://{address}"), MockServer(handle))
}

fn run(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime should be created")
        .block_on(future);
}

fn assert_no_credentials(storage: &but_forge_storage::Controller) {
    assert!(
        list_known_gitlab_accounts(storage)
            .expect("stored accounts should be readable")
            .is_empty(),
        "failed validation must not store credentials"
    );
}

#[test]
fn self_hosted_pat_uses_local_ca_and_keeps_certificate_validation() {
    const CASE_ENV: &str = "BUT_GITLAB_TEST_TLS_CASE";
    const FIXTURE_ENV: &str = "BUT_GITLAB_TEST_TLS_DIR";
    let Ok(case) = std::env::var(CASE_ENV) else {
        use rcgen::{
            BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
            KeyPair, KeyUsagePurpose,
        };
        use time::{Duration, OffsetDateTime};

        let fixtures = tempfile::tempdir().expect("TLS fixture directory should be created");
        let now = OffsetDateTime::now_utc();
        let mut ca_params = CertificateParams::default();
        ca_params.not_before = now - Duration::days(1);
        ca_params.not_after = now + Duration::days(2);
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyCertSign,
        ];
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "GitButler TLS test CA");
        let ca_key = KeyPair::generate().expect("CA key should be generated");
        let ca_certificate = ca_params
            .self_signed(&ca_key)
            .expect("CA certificate should be generated");
        let unrelated_ca = ca_params
            .self_signed(&KeyPair::generate().expect("unrelated CA key should be generated"))
            .expect("unrelated CA certificate should be generated");
        let mut server_params = CertificateParams::new(vec!["localhost".into()])
            .expect("localhost certificate parameters should be valid");
        server_params.not_before = ca_params.not_before;
        server_params.not_after = ca_params.not_after;
        server_params
            .distinguished_name
            .push(DnType::CommonName, "localhost");
        server_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        server_params.use_authority_key_identifier_extension = true;
        let server_key = KeyPair::generate().expect("server key should be generated");
        let server_certificate = server_params
            .signed_by(&server_key, &Issuer::new(ca_params, ca_key))
            .expect("server certificate should be signed by the CA");
        for (name, pem) in [
            ("ca.pem", ca_certificate.pem()),
            ("unrelated-ca.pem", unrelated_ca.pem()),
            ("server.pem", server_certificate.pem()),
            ("server-key.pem", server_key.serialize_pem()),
        ] {
            std::fs::write(fixtures.path().join(name), pem)
                .expect("generated TLS fixture should be written");
        }
        // Separate processes keep trust-store environment changes out of parallel tests.
        let empty = tempfile::tempdir().expect("empty trust directory should be created");
        let empty_bundle = empty.path().join("empty.pem");
        std::fs::write(&empty_bundle, b"").expect("empty trust bundle should be created");
        let ca = fixtures.path().join("ca.pem");
        let unrelated_ca = fixtures.path().join("unrelated-ca.pem");
        let ca_dir = tempfile::tempdir().expect("local CA directory should be created");
        std::fs::copy(&ca, ca_dir.path().join("ca.pem"))
            .expect("local CA directory should contain the certificate");
        // Trust directories can also contain PEM entries that are not X.509 certificates.
        std::fs::write(
            ca_dir.path().join("malformed.pem"),
            b"-----BEGIN CERTIFICATE-----\nAQ==\n-----END CERTIFICATE-----\n",
        )
        .expect("local CA directory should contain a malformed certificate");
        for case in ["trusted", "trusted-dir", "untrusted", "wrong-host"] {
            let output = std::process::Command::new(
                std::env::current_exe().expect("test executable should be available"),
            )
            .args([
                "--exact",
                "self_hosted_pat_uses_local_ca_and_keeps_certificate_validation",
                "--nocapture",
            ])
            .env(CASE_ENV, case)
            .env(FIXTURE_ENV, fixtures.path())
            .env(
                "SSL_CERT_FILE",
                if case == "untrusted" {
                    &unrelated_ca
                } else if case == "trusted-dir" {
                    &empty_bundle
                } else {
                    &ca
                },
            )
            .env(
                "SSL_CERT_DIR",
                if case == "trusted-dir" {
                    ca_dir.path()
                } else {
                    empty.path()
                },
            )
            .env("NO_PROXY", "*")
            .output()
            .expect("isolated TLS test should start");
            assert!(
                output.status.success(),
                "{case} TLS case should pass:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };

    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let fixtures = std::path::PathBuf::from(
        std::env::var_os(FIXTURE_ENV).expect("isolated TLS case should have generated fixtures"),
    );
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("server protocol versions should be supported")
    .with_no_client_auth()
    .with_single_cert(
        vec![
            CertificateDer::from_pem_file(fixtures.join("server.pem"))
                .expect("server certificate should parse"),
        ],
        PrivateKeyDer::from_pem_file(fixtures.join("server-key.pem"))
            .expect("server key should parse"),
    )
    .expect("TLS server should be configured");
    let listener = TcpListener::bind("127.0.0.1:0").expect("TLS mock should bind");
    listener
        .set_nonblocking(true)
        .expect("TLS mock should be nonblocking");
    let port = listener
        .local_addr()
        .expect("TLS mock should have a port")
        .port();
    let trusted = matches!(case.as_str(), "trusted" | "trusted-dir");
    let server = MockServer(std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("expected a TLS connection: {err}"),
            }
        };
        socket
            .set_nonblocking(false)
            .expect("accepted TLS socket should be blocking");
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("TLS read should be bounded");
        socket
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("TLS write should be bounded");
        let connection = rustls::ServerConnection::new(Arc::new(config))
            .expect("TLS connection should be created");
        let mut stream = rustls::StreamOwned::new(connection, socket);
        let handshake = stream.conn.complete_io(&mut stream.sock);
        if !trusted {
            assert!(
                handshake.is_err(),
                "invalid server certificate should fail the TLS handshake"
            );
            return;
        }
        handshake.expect("trusted local CA should allow the TLS handshake");
        assert_eq!(
            request_target(&mut stream),
            "/api/v4/user",
            "PAT validation should fetch the user over TLS"
        );
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ALICE}", ALICE.len())
            .expect("TLS response should be writable");
        stream.flush().expect("TLS response should be flushed");
    }));
    let hostname = if case == "wrong-host" {
        "127.0.0.1"
    } else {
        "localhost"
    };
    let host = format!("https://{hostname}:{port}");
    memory_keyring::install();
    run(async {
        let dir = tempfile::tempdir().expect("temporary storage should be created");
        let storage = but_forge_storage::Controller::from_path(dir.path());
        let result =
            store_selfhosted_pat(&host, &Sensitive("local-ca-token".into()), &storage).await;
        if trusted {
            let response = result.unwrap_or_else(|err| {
                panic!("locally trusted GitLab should authenticate: {err:#}")
            });
            server.finish();
            assert_eq!(
                response.username, "alice",
                "authenticated user should be returned"
            );
            assert_eq!(
                list_known_gitlab_accounts(&storage).unwrap().len(),
                1,
                "successful TLS authentication should store credentials"
            );
        } else {
            server.finish();
            assert!(
                result.is_err(),
                "untrusted certificates and wrong hostnames must fail authentication"
            );
            assert_no_credentials(&storage);
        }
    });
}

#[test]
fn self_hosted_pat_validation_distinguishes_auth_transport_and_success() {
    memory_keyring::install();

    run(async {
        for (status, expected_code) in [(401, "GitLabUnauthorized"), (403, "GitLabForbidden")] {
            let (host, server) = mock_gitlab(vec![(status, REJECTED)]);
            let dir = tempfile::tempdir().expect("temporary storage should be created");
            let storage = but_forge_storage::Controller::from_path(dir.path());
            let error = store_selfhosted_pat(&host, &Sensitive("bad-token".into()), &storage)
                .await
                .expect_err("rejected PAT should fail validation");
            server.finish();

            assert_eq!(
                error.custom_context_or_error_chain().code.to_string(),
                expected_code,
                "HTTP auth status should survive the API boundary"
            );
            assert_no_credentials(&storage);
        }

        let (host, server) = mock_tls_failure();
        let dir = tempfile::tempdir().expect("temporary storage should be created");
        let storage = but_forge_storage::Controller::from_path(dir.path());
        let error = store_selfhosted_pat(&host, &Sensitive("token".into()), &storage)
            .await
            .expect_err("TLS failure should fail validation");
        server.finish();
        assert_eq!(
            error.custom_context_or_error_chain().code.to_string(),
            "Unknown",
            "TLS failure should retain the existing fallback classification"
        );
        assert_no_credentials(&storage);

        // Users enter either the instance URL or its API URL, with or without a trailing slash.
        for suffix in ["", "/", "/api/v4", "/api/v4/"] {
            let (host, server) = mock_gitlab(vec![(200, ALICE)]);
            let host = format!("{host}{suffix}");
            let dir = tempfile::tempdir().expect("temporary storage should be created");
            let storage = but_forge_storage::Controller::from_path(dir.path());
            let response = store_selfhosted_pat(&host, &Sensitive("good-token".into()), &storage)
                .await
                .unwrap_or_else(|err| panic!("valid PAT for '{host}' should be stored: {err:#}"));
            server.finish();
            assert_eq!(
                response.username, "alice",
                "authenticated user should be returned"
            );
            assert_eq!(
                list_known_gitlab_accounts(&storage)
                    .expect("stored accounts should be readable")
                    .len(),
                1,
                "successful validation should store credentials"
            );
        }
    });
}

#[test]
fn self_hosted_pat_validation_rejects_host_without_scheme_before_any_request() {
    memory_keyring::install();

    run(async {
        for host in [
            "gitlab.example.com",
            "gitlab.example.com/api/v4",
            "localhost:8080",
        ] {
            let dir = tempfile::tempdir().expect("temporary storage should be created");
            let storage = but_forge_storage::Controller::from_path(dir.path());
            let error = store_selfhosted_pat(host, &Sensitive("token".into()), &storage)
                .await
                .expect_err("host without a scheme should fail validation");
            let context = error.custom_context_or_error_chain();
            assert_eq!(
                context.code.to_string(),
                "GitLabInvalidHost",
                "a host without a scheme should be classified for the host field"
            );
            assert!(
                context.to_string().contains(host),
                "error should name the host, got: {context}"
            );
            assert_no_credentials(&storage);
        }
    });
}

#[test]
fn stored_account_refresh_classifies_auth_rejection_and_clears_cache() {
    memory_keyring::install();

    run(async {
        for (status, expected_code) in [(401, "GitLabUnauthorized"), (403, "GitLabForbidden")] {
            let (host, server) = mock_gitlab(vec![(200, ALICE), (status, REJECTED)]);
            let dir = tempfile::tempdir().expect("temporary storage should be created");
            let storage = but_forge_storage::Controller::from_path(dir.path());
            store_selfhosted_pat(&host, &Sensitive("token".into()), &storage)
                .await
                .expect("valid PAT should be stored");
            let account = GitlabAccountIdentifier::selfhosted("alice", &host);
            let cached_profile = || {
                storage
                    .cached_profile(&account.cache_key())
                    .expect("cached profile should be readable")
            };
            assert!(
                cached_profile().is_some(),
                "successful validation should cache the profile"
            );

            let error = get_gl_user(&account, &storage)
                .await
                .expect_err("rejected stored token should fail the refresh");
            server.finish();
            assert_eq!(
                error.custom_context_or_error_chain().code.to_string(),
                expected_code,
                "a stored-token rejection should carry the same code as PAT validation"
            );
            assert!(
                cached_profile().is_none(),
                "auth rejection should clear the cached profile"
            );
        }
    });
}

/// Forgetting must not depend on the token: a different build kind may have stored it,
/// or the keychain may refuse the read, and the account still has to go.
#[test]
fn forget_removes_an_account_whose_token_is_missing() {
    memory_keyring::install();
    let dir = tempfile::tempdir().unwrap();
    let storage = but_forge_storage::Controller::from_path(dir.path());
    storage
        .add_gitlab_account(&but_forge_storage::settings::GitLabAccount::Pat {
            username: "alice".into(),
            access_token_key: "gitlab_pat_alice".into(),
        })
        .unwrap();
    let account = GitlabAccountIdentifier::pat("alice");
    assert_eq!(
        list_known_gitlab_accounts(&storage).unwrap(),
        std::slice::from_ref(&account)
    );

    but_gitlab::forget_gl_access_token(&account, &storage).unwrap();

    assert_eq!(list_known_gitlab_accounts(&storage).unwrap(), []);
}

/// One canned reply for the read mock; `next_page` is served as `X-Next-Page`.
struct Reply {
    status: u16,
    body: String,
    next_page: Option<&'static str>,
}

fn reply(status: u16, body: impl Into<String>) -> Reply {
    Reply {
        status,
        body: body.into(),
        next_page: None,
    }
}

fn page(body: impl Into<String>, next_page: &'static str) -> Reply {
    Reply {
        next_page: Some(next_page),
        ..reply(200, body)
    }
}

struct ReadMockServer(std::thread::JoinHandle<Vec<String>>);

impl ReadMockServer {
    /// The request targets served, in order.
    fn finish(self) -> Vec<String> {
        self.0.join().expect("read mock server should finish")
    }
}

/// Serve `replies` in order, one per connection, to any path. A reply the
/// client never asks for fails the test instead of hanging it.
fn mock_gitlab_reads(replies: Vec<Reply>) -> (String, ReadMockServer) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock server should bind");
    listener
        .set_nonblocking(true)
        .expect("mock server should be nonblocking");
    let address = listener
        .local_addr()
        .expect("mock server should have an address");
    let handle = std::thread::spawn(move || {
        let mut targets = Vec::new();
        for reply in replies {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(err)
                        if err.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(err) => panic!("expected another request: {err}"),
                }
            };
            stream
                .set_nonblocking(false)
                .expect("accepted stream should be blocking");
            targets.push(request_target(&mut stream));
            write!(
                stream,
                "HTTP/1.1 {} Mock\r\nContent-Type: application/json\r\nX-Next-Page: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.status,
                reply.next_page.unwrap_or_default(),
                reply.body.len(),
                reply.body
            )
            .expect("mock response should be writable");
        }
        targets
    });
    (format!("http://{address}"), ReadMockServer(handle))
}

const TOKEN: &str = "synthetic-token-that-must-not-leak";
const MERGE_STATUS: &str = r#"{"merge_status":"can_be_merged","user_notes_count":0}"#;
const PROJECT: &str = r#"{"id":7,"path_with_namespace":"group/repo","ssh_url_to_repo":"git@gitlab.example:group/repo.git","http_url_to_repo":"https://gitlab.example/group/repo.git","default_branch":"main"}"#;

fn mr(iid: i64) -> String {
    format!(
        r#"{{"web_url":"https://gitlab.example/mr/{iid}","iid":{iid},"title":"MR {iid}","description":null,"author":null,"labels":[],"draft":false,"source_branch":"topic-{iid}","target_branch":"main","sha":"0123456789abcdef0123456789abcdef01234567","merge_commit_sha":null,"squash_commit_sha":null,"created_at":null,"updated_at":null,"merged_at":null,"closed_at":null,"project_id":7,"source_project_id":7,"target_project_id":7,"assignees":[],"reviewers":[],"merge_when_pipeline_succeeds":false}}"#
    )
}

/// A merge request into project 7 as GraphQL has it, with the id and status of its pipeline.
fn merge_request(source_project: i64, pipeline: Option<(&str, &str)>) -> String {
    let pipeline = pipeline.map_or("null".to_owned(), |(id, status)| {
        format!(r#"{{"id":"gid://gitlab/Ci::Pipeline/{id}","status":"{status}"}}"#)
    });
    format!(
        r#"{{"sourceProjectId":{source_project},"targetProjectId":7,"headPipeline":{pipeline}}}"#
    )
}

fn merge_requests(nodes: &[String]) -> String {
    let nodes = nodes.join(",");
    format!(r#"{{"data":{{"project":{{"mergeRequests":{{"nodes":[{nodes}]}}}}}}}}"#)
}

fn pipeline() -> String {
    merge_requests(&[merge_request(7, Some(("5", "SUCCESS")))])
}

fn job(id: i64) -> String {
    format!(
        r#"{{"id":{id},"name":"job-{id}","status":"success","allow_failure":false,"started_at":null,"finished_at":null,"web_url":null,"pipeline":{{"id":5,"web_url":null,"status":"success"}}}}"#
    )
}

/// A self-hosted account stored against the read mock, so every read below
/// resolves its client through the same stored-credential lookup the API uses.
struct StoredAccount {
    server: ReadMockServer,
    storage: but_forge_storage::Controller,
    account: GitlabAccountIdentifier,
    host: String,
    _dir: tempfile::TempDir,
}

async fn stored_account(replies: Vec<Reply>) -> StoredAccount {
    let mut all = vec![reply(200, ALICE)];
    all.extend(replies);
    let (host, server) = mock_gitlab_reads(all);
    let dir = tempfile::tempdir().expect("temporary storage should be created");
    let storage = but_forge_storage::Controller::from_path(dir.path());
    store_selfhosted_pat(&host, &Sensitive(TOKEN.into()), &storage)
        .await
        .expect("valid PAT should be stored");
    StoredAccount {
        server,
        storage,
        account: GitlabAccountIdentifier::selfhosted("alice", &host),
        host,
        _dir: dir,
    }
}

/// The public read wrappers the desktop polls through `list_reviews`,
/// `get_review` and `list_ci_checks`.
#[derive(Debug, Clone, Copy)]
enum Read {
    OpenList,
    CommitList,
    RecentlyClosed,
    Get,
    MergeStatus,
    PipelineJobs,
}

/// Perform `read` through the stored account and report how many items it returned.
async fn perform(
    read: Read,
    storage: &but_forge_storage::Controller,
    account: &GitlabAccountIdentifier,
) -> anyhow::Result<usize> {
    let account = Some(account);
    let project = GitLabProjectId::new("group", "repo");
    Ok(match read {
        Read::OpenList => but_gitlab::mr::list(account, project, storage).await?.len(),
        Read::CommitList => {
            but_gitlab::mr::list_for_commit(account, project, "0123456789abcdef", storage)
                .await?
                .len()
        }
        Read::RecentlyClosed => but_gitlab::mr::list_recently_closed(account, project, storage)
            .await?
            .len(),
        Read::Get => {
            but_gitlab::mr::get(account, project, 1, storage).await?;
            1
        }
        Read::MergeStatus => {
            but_gitlab::mr::get_merge_status(account, project, 1, storage).await?;
            1
        }
        Read::PipelineJobs => {
            but_gitlab::checks::list_pipeline_jobs_for_ref(account, project, "main", storage)
                .await?
                .len()
        }
    })
}

#[test]
fn rejected_token_on_read_paths_carries_the_unauthorized_code_on_every_seam() {
    memory_keyring::install();

    run(async {
        let seams: Vec<(Read, Vec<Reply>)> = vec![
            (Read::OpenList, vec![reply(401, REJECTED)]),
            (
                Read::OpenList,
                vec![page(format!("[{}]", mr(1)), "2"), reply(401, REJECTED)],
            ),
            (Read::CommitList, vec![reply(401, REJECTED)]),
            (Read::RecentlyClosed, vec![reply(401, REJECTED)]),
            (
                Read::RecentlyClosed,
                vec![reply(200, "[]"), reply(401, REJECTED)],
            ),
            (Read::Get, vec![reply(401, REJECTED)]),
            (Read::MergeStatus, vec![reply(401, REJECTED)]),
            (Read::PipelineJobs, vec![reply(401, REJECTED)]),
            (
                Read::PipelineJobs,
                vec![reply(200, pipeline()), reply(401, REJECTED)],
            ),
            (
                Read::PipelineJobs,
                vec![
                    reply(200, pipeline()),
                    page(format!("[{}]", job(1)), "2"),
                    reply(401, REJECTED),
                ],
            ),
        ];
        // A 401 on a read path is the same rejected token the account refresh reports.
        assert_terminal_on_every_seam(
            seams,
            "GitLabUnauthorized",
            "GitLab did not accept the token.",
            "HTTP 401",
        )
        .await;
    });
}

/// A 403 on a review listing will not clear up on the next poll either, so it
/// is terminal too; single-MR and CI reads keep their 403 handling below.
#[test]
fn forbidden_review_listing_carries_the_access_refusal_code() {
    memory_keyring::install();

    run(async {
        let seams: Vec<(Read, Vec<Reply>)> = vec![
            (Read::OpenList, vec![reply(403, REJECTED)]),
            (
                Read::OpenList,
                vec![page(format!("[{}]", mr(1)), "2"), reply(403, REJECTED)],
            ),
            (Read::CommitList, vec![reply(403, REJECTED)]),
            (Read::RecentlyClosed, vec![reply(403, REJECTED)]),
            (
                Read::RecentlyClosed,
                vec![reply(200, "[]"), reply(403, REJECTED)],
            ),
        ];
        assert_terminal_on_every_seam(
            seams,
            "GitLabForbidden",
            "GitLab refused access for the token.",
            "HTTP 403",
        )
        .await;
    });
}

#[test]
fn missing_project_on_open_listing_carries_the_not_found_code() {
    memory_keyring::install();

    run(async {
        let seams = vec![
            (Read::OpenList, vec![reply(404, REJECTED)]),
            (Read::OpenList, vec![reply(404, "<html>Not Found</html>")]),
            (Read::OpenList, vec![reply(404, "")]),
            (
                Read::OpenList,
                vec![page(format!("[{}]", mr(1)), "2"), reply(404, REJECTED)],
            ),
        ];
        assert_terminal_on_every_seam(
            seams,
            "GitLabProjectNotFound",
            "GitLab could not find this project, or your token cannot see it.",
            "HTTP 404",
        )
        .await;
    });
}

/// Every seam fails with `code` and only the static `message`, keeps `status`
/// in the chain for logs, and leaks neither the token nor the host.
async fn assert_terminal_on_every_seam(
    seams: Vec<(Read, Vec<Reply>)>,
    code: &str,
    message: &str,
    status: &str,
) {
    for (read, replies) in seams {
        let requests = replies.len() + 1;
        let fixture = stored_account(replies).await;
        let error = perform(read, &fixture.storage, &fixture.account)
            .await
            .expect_err("a terminal failure must fail the read, never return a partial page");
        let StoredAccount { server, host, .. } = fixture;
        assert_eq!(
            server.finish().len(),
            requests,
            "{read:?}: every page up to the failure should have been requested"
        );

        let context = error.custom_context_or_error_chain();
        assert_eq!(
            context.code.to_string(),
            code,
            "{read:?}: the poller stops on this code: {error:#}"
        );
        assert_eq!(
            context.message.as_deref(),
            Some(message),
            "{read:?}: the API sends only the static guidance"
        );
        let chain = format!("{error:#}");
        assert!(
            chain.contains(status),
            "{read:?}: the status should stay in the chain for logs: {chain}"
        );
        let debug = format!("{error:?}");
        assert!(
            !debug.contains(TOKEN)
                && !debug.contains(&host)
                && !debug.contains("group")
                && !debug.contains("repo"),
            "{read:?}: neither credentials nor project identifiers may reach the error: {debug}"
        );
    }
}

#[test]
fn read_failures_other_than_a_rejected_token_stay_unclassified() {
    memory_keyring::install();

    run(async {
        let cases: Vec<(Read, Vec<Reply>, &str)> = vec![
            (Read::CommitList, vec![reply(404, REJECTED)], "404"),
            (Read::RecentlyClosed, vec![reply(404, REJECTED)], "404"),
            (Read::Get, vec![reply(404, REJECTED)], "404"),
            (Read::MergeStatus, vec![reply(404, REJECTED)], "404"),
            (Read::OpenList, vec![reply(429, REJECTED)], "429"),
            // Auth wording in the body of another status is not a rejection.
            (
                Read::OpenList,
                vec![reply(500, r#"{"message":"401 Unauthorized"}"#)],
                "500",
            ),
            (
                Read::OpenList,
                vec![reply(200, "not json")],
                "error decoding response body",
            ),
            (Read::Get, vec![reply(500, REJECTED)], "500"),
            (Read::Get, vec![reply(403, REJECTED)], "403"),
            (Read::MergeStatus, vec![reply(403, REJECTED)], "403"),
            (Read::PipelineJobs, vec![reply(500, REJECTED)], "500"),
            (Read::PipelineJobs, vec![reply(403, REJECTED)], "403"),
            (
                Read::PipelineJobs,
                vec![
                    reply(200, r#"{"data":{"project":null}}"#),
                    reply(404, REJECTED),
                ],
                "404",
            ),
            // GraphQL reports its own errors with a 200.
            (
                Read::PipelineJobs,
                vec![reply(200, r#"{"errors":[{"message":"Timeout"}]}"#)],
                "Timeout",
            ),
            (
                Read::PipelineJobs,
                vec![reply(200, pipeline()), reply(403, REJECTED)],
                "403",
            ),
        ];
        for (read, replies, detail) in cases {
            let fixture = stored_account(replies).await;
            let error = perform(read, &fixture.storage, &fixture.account)
                .await
                .expect_err("a failed read should surface");
            fixture.server.finish();
            let context = error.custom_context_or_error_chain();
            assert_eq!(
                context.code.to_string(),
                "Unknown",
                "{read:?}: only a rejected token is terminal for the poller: {error:#}"
            );
            assert!(
                context
                    .message
                    .as_deref()
                    .is_some_and(|message| message.contains(detail)),
                "{read:?}: an unclassified failure keeps its detail for the user: {error:#}"
            );
        }

        // The stored account outlives its mock: the next read is refused.
        let fixture = stored_account(vec![]).await;
        fixture.server.finish();
        let error = perform(Read::OpenList, &fixture.storage, &fixture.account)
            .await
            .expect_err("an unreachable host should fail the read");
        assert_eq!(
            error.custom_context_or_error_chain().code.to_string(),
            "NetworkError",
            "transport failures keep their existing outage classification: {error:#}"
        );
    });
}

#[test]
fn checks_come_from_the_pipeline_of_the_projects_own_newest_merge_request() {
    memory_keyring::install();

    run(async {
        let fork = merge_request(8, Some(("6", "FAILED")));
        let newest = merge_request(7, Some(("5", "SUCCESS")));
        let older = merge_request(7, Some(("4", "FAILED")));
        let fixture = stored_account(vec![
            reply(200, merge_requests(&[fork, newest, older])),
            reply(200, format!("[{}]", job(1))),
        ])
        .await;
        perform(Read::PipelineJobs, &fixture.storage, &fixture.account)
            .await
            .expect("the pipeline should be found");
        let requests = fixture.server.finish();
        let lookup = urlencoding::decode(&requests[1]).expect("the query should be UTF-8");
        for part in [
            "/api/graphql?",
            r#""project":"group/repo""#,
            r#""branch":"main""#,
            "sourceBranches:+[$branch],+sort:+CREATED_DESC",
        ] {
            assert!(
                lookup.contains(part),
                "the newest merge requests of the branch are asked for with {part}: {lookup}"
            );
        }
        assert_eq!(
            requests[2], "/api/v4/projects/group%2Frepo/pipelines/5/jobs?per_page=100&page=1",
            "a fork's merge request and an older one don't decide the checks"
        );
    });
}

#[test]
fn branches_without_a_merge_request_pipeline_have_no_checks() {
    memory_keyring::install();

    run(async {
        for body in [
            merge_requests(&[]),
            merge_requests(&[merge_request(8, Some(("6", "SUCCESS")))]),
            merge_requests(&[merge_request(7, None)]),
        ] {
            let fixture = stored_account(vec![reply(200, body.as_str())]).await;
            let jobs = perform(Read::PipelineJobs, &fixture.storage, &fixture.account)
                .await
                .expect("a missing pipeline is no failure");
            fixture.server.finish();
            assert_eq!(jobs, 0, "there is no pipeline to list jobs of: {body}");
        }
    });
}

#[test]
fn checks_of_a_project_that_moved_are_found_at_its_new_path() {
    memory_keyring::install();

    run(async {
        let missing = r#"{"data":{"project":null}}"#;
        let fixture = stored_account(vec![
            reply(200, missing),
            reply(200, PROJECT.replace("group/repo", "new-group/repo")),
            reply(200, pipeline()),
            reply(200, format!("[{}]", job(1))),
        ])
        .await;
        let jobs = perform(Read::PipelineJobs, &fixture.storage, &fixture.account)
            .await
            .expect("a project that moved should still be found");
        let requests = fixture.server.finish();
        assert_eq!(jobs, 1, "the jobs are those of the project that moved");
        assert_eq!(
            requests[2], "/api/v4/projects/group%2Frepo",
            "REST is asked where the project is now"
        );
        assert!(
            requests[3].contains("new-group%2Frepo"),
            "the pipeline is looked up again at the new path: {}",
            requests[3]
        );
    });
}

#[test]
fn a_pipeline_whose_status_no_job_explains_is_a_check_itself() {
    memory_keyring::install();

    run(async {
        let passed = job(1);
        let failed = passed.replace("success", "failed");
        let optional = failed.replace(r#""allow_failure":false"#, r#""allow_failure":true"#);
        let running = passed.replace("success", "running");
        for (status, jobs, is_check) in [
            ("FAILED", vec![&passed, &failed], false),
            ("FAILED", vec![&passed, &optional], true),
            ("FAILED", vec![], true),
            ("RUNNING", vec![&passed, &running], false),
            ("RUNNING", vec![&passed], true),
            ("SUCCESS", vec![&passed, &optional], false),
            ("SUCCESS", vec![], true),
            ("SKIPPED", vec![], false),
        ] {
            let listed: Vec<_> = jobs.iter().map(|job| job.as_str()).collect();
            let fixture = stored_account(vec![
                reply(
                    200,
                    merge_requests(&[merge_request(7, Some(("5", status)))]),
                ),
                reply(200, format!("[{}]", listed.join(","))),
            ])
            .await;
            let checks = but_gitlab::checks::list_pipeline_jobs_for_ref(
                Some(&fixture.account),
                GitLabProjectId::new("group", "repo"),
                "main",
                &fixture.storage,
            )
            .await
            .expect("the pipeline should be readable");
            fixture.server.finish();
            let added: Vec<_> = checks[jobs.len()..]
                .iter()
                .map(|check| (check.name.as_str(), check.status.to_uppercase()))
                .collect();
            let expected = is_check.then(|| ("Pipeline #5", status.to_owned()));
            assert_eq!(
                added,
                Vec::from_iter(expected),
                "only a status that no job explains is a check: {status} with {listed:?}"
            );
            for check in &checks[jobs.len()..] {
                let url = check.web_url.as_deref().unwrap_or_default();
                assert!(
                    url.ends_with("/group/repo/-/pipelines/5"),
                    "the check opens the pipeline's page: {url}"
                );
            }
        }
    });
}

#[test]
fn read_paths_still_return_data_across_pages() {
    memory_keyring::install();

    run(async {
        let cases: Vec<(Read, Vec<Reply>, usize)> = vec![
            (
                Read::OpenList,
                vec![
                    page(format!("[{}]", mr(1)), "2"),
                    reply(200, format!("[{}]", mr(2))),
                ],
                2,
            ),
            (
                Read::RecentlyClosed,
                vec![
                    reply(200, format!("[{}]", mr(3))),
                    reply(200, format!("[{}]", mr(4))),
                ],
                2,
            ),
            (Read::Get, vec![reply(200, mr(1)), reply(200, PROJECT)], 1),
            (Read::MergeStatus, vec![reply(200, MERGE_STATUS)], 1),
            (
                Read::PipelineJobs,
                vec![
                    reply(200, pipeline()),
                    page(format!("[{}]", job(1)), "2"),
                    reply(200, format!("[{}]", job(2))),
                ],
                2,
            ),
        ];
        for (read, replies, expected) in cases {
            let requests = replies.len() + 1;
            let fixture = stored_account(replies).await;
            let items = perform(read, &fixture.storage, &fixture.account)
                .await
                .expect("successful reads should still return data");
            assert_eq!(
                fixture.server.finish().len(),
                requests,
                "{read:?}: every advertised page should be requested"
            );
            assert_eq!(items, expected, "{read:?}: all pages should be returned");
        }
    });
}
