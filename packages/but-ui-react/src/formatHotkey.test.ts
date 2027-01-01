import { formatAsText } from "./formatHotkey.ts";
import { describe, expect, test } from "vitest";

describe("formatAsText", () => {
	test("a chord is one run, with no spaces", () => {
		expect(formatAsText("Mod+Alt+B")).not.toContain(" ");
	});

	test("a sequence keeps a space between its keys", () => {
		expect(formatAsText(["G", "F"])).toBe("G F");
	});
});
