import { usePreferredAzureAccount } from "$lib/forge/azure/hooks.svelte";
import { inject } from "@gitbutler/core/context";
import { flushSync } from "svelte";
import { expect, test, vi } from "vitest";

vi.mock("@gitbutler/core/context", async (importOriginal) => ({
	...(await importOriginal<typeof import("@gitbutler/core/context")>()),
	inject: vi.fn(),
}));
vi.mock("$lib/project/projectsService", () => ({ PROJECTS_SERVICE: Symbol() }));
vi.mock("$lib/forge/forgeInfo.svelte", () => ({ FORGE_INFO_SERVICE: Symbol() }));

test("repairs the same fallback again after a successful save or a project switch", () => {
	function account(username: string) {
		return {
			type: "pat",
			info: { organization: "contoso", username },
		};
	}
	const fallback = account("alice");
	function project(id: string, username: string, provider = "azure") {
		return {
			id,
			preferred_forge_user: { provider, details: account(username) },
		};
	}
	let current = $state.raw(project("one", "forgotten"));
	const updatePreferredForgeUser = vi.fn();
	vi.mocked(inject)
		.mockReturnValueOnce({ accounts: () => ({ response: [fallback] }) })
		.mockReturnValueOnce({ getProject: () => ({ response: current }), updatePreferredForgeUser })
		.mockReturnValueOnce({
			get: () => ({ response: { name: "azure", baseUrl: "https://dev.azure.com/contoso" } }),
		});
	const dispose = $effect.root(() => {
		usePreferredAzureAccount({
			get current() {
				return current.id;
			},
		});
	});
	try {
		flushSync();
		for (const next of [
			project("one", "forgotten"),
			project("one", "alice"),
			project("one", "forgotten"),
			project("two", "forgotten"),
			project("three", "old", "github"),
			project("three", "old", "github"),
		]) {
			current = next;
			flushSync();
		}
		const preference = { provider: "azure", details: fallback };
		expect(updatePreferredForgeUser.mock.calls).toEqual([
			["one", preference],
			["one", preference],
			["two", preference],
			["three", preference],
		]);
	} finally {
		dispose();
	}
});
