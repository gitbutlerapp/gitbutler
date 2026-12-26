import {
	azureAccountIdentifierToString,
	azureOrganizationFromUrl,
	isSameAzureAccountIdentifier,
	stringToAzureAccountIdentifier,
} from "$lib/forge/azure/azureUserService.svelte";
import { describe, expect, test } from "vitest";
import type { AzureAccountIdentifier } from "@gitbutler/but-sdk";

describe("azureOrganizationFromUrl", () => {
	test("reads the organization from repository URLs", () => {
		expect(azureOrganizationFromUrl("https://dev.azure.com/Contoso/Web%20App/_git/site")).toBe(
			"contoso",
		);
		expect(azureOrganizationFromUrl("https://contoso.visualstudio.com/Project/_git/site")).toBe(
			"contoso",
		);
		expect(azureOrganizationFromUrl("not a url")).toBeUndefined();
	});
});

const UNIT_SEP = "\u001F";

const account: AzureAccountIdentifier = {
	type: "pat",
	info: { organization: "contoso", username: "alice@example.com" },
};

describe("azure account identifier serialization", () => {
	test("round-trips a pat account with its organization", () => {
		const serialized = azureAccountIdentifierToString(account);
		expect(serialized).toBe(`pat${UNIT_SEP}contoso${UNIT_SEP}alice@example.com`);
		expect(stringToAzureAccountIdentifier(serialized)).toStrictEqual(account);
	});

	test("round-trips accounts signed in through other tools", () => {
		for (const type of ["gitCredentialManager", "azureCli"] as const) {
			const other: AzureAccountIdentifier = { type, info: account.info };
			expect(stringToAzureAccountIdentifier(azureAccountIdentifierToString(other))).toStrictEqual(
				other,
			);
			expect(isSameAzureAccountIdentifier(account, other)).toBe(false);
		}
	});

	test("returns null for malformed or unsupported values", () => {
		expect(stringToAzureAccountIdentifier(`pat${UNIT_SEP}contoso`)).toBeNull();
		expect(stringToAzureAccountIdentifier(`oauth${UNIT_SEP}contoso${UNIT_SEP}a`)).toBeNull();
		expect(stringToAzureAccountIdentifier("")).toBeNull();
	});
});

describe("isSameAzureAccountIdentifier", () => {
	test("ignores organization case, as Azure DevOps does", () => {
		const other: AzureAccountIdentifier = {
			type: "pat",
			info: { organization: "Contoso", username: "alice@example.com" },
		};
		expect(isSameAzureAccountIdentifier(account, other)).toBe(true);
	});

	test("tells apart the same user in different organizations", () => {
		const other: AzureAccountIdentifier = {
			type: "pat",
			info: { organization: "fabrikam", username: "alice@example.com" },
		};
		expect(isSameAzureAccountIdentifier(account, other)).toBe(false);
	});
});
