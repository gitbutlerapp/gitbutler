import { codeContentToTokens, parseHunk, SectionType } from "$lib/utils/diffParsing";
import { describe, expect, test } from "vitest";

test("parseHunk preserves line numbers around a missing newline and strips CRLF for display", () => {
	const patch = "@@ -1,2 +1,2 @@\n same\r\n-last\n\\ No newline at end of file\n+last\r\n";
	expect(parseHunk(patch).contentSections).toEqual([
		{
			sectionType: SectionType.Context,
			lines: [{ beforeLineNumber: 1, afterLineNumber: 1, content: "same" }],
		},
		{
			sectionType: SectionType.RemovedLines,
			lines: [{ beforeLineNumber: 2, content: "last" }],
		},
		{
			sectionType: SectionType.AddedLines,
			lines: [{ afterLineNumber: 2, content: "last" }],
		},
	]);
});

describe.concurrent("codeContentToTokens", () => {
	test("returns one token array per line", () => {
		const result = codeContentToTokens("line1\nline2\nline3", undefined);
		expect(result).toHaveLength(3);
	});

	test("sanitizes HTML entities in plain text fallback", () => {
		const result = codeContentToTokens('<script>alert("xss")</script>', undefined);
		const html = result[0].join("");
		expect(html).not.toContain("<script>");
		expect(html).toContain("&lt;script&gt;");
		expect(html).toContain("&quot;");
	});

	test("sanitizes ampersands", () => {
		const result = codeContentToTokens("a && b", undefined);
		const html = result[0].join("");
		expect(html).toContain("&amp;&amp;");
	});

	test("sanitizes single quotes", () => {
		const result = codeContentToTokens("it's", undefined);
		const html = result[0].join("");
		expect(html).toContain("&#39;");
	});

	test("wraps content in span with data-no-drag", () => {
		const result = codeContentToTokens("hello", undefined);
		const html = result[0].join("");
		expect(html).toContain("data-no-drag");
	});
});
