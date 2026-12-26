import {
	AZURE_USER_SERVICE,
	azureOrganizationFromUrl,
	isSameAzureAccountIdentifier,
} from "$lib/forge/azure/azureUserService.svelte";
import { FORGE_INFO_SERVICE } from "$lib/forge/forgeInfo.svelte";
import { PROJECTS_SERVICE } from "$lib/project/projectsService";
import { inject } from "@gitbutler/core/context";
import { reactive } from "@gitbutler/shared/reactiveUtils.svelte";
import type { ForgeUserQuery } from "$lib/forge/interface/types";
import type { AzureAccountIdentifier, ForgeUser } from "@gitbutler/but-sdk";
import type { Reactive } from "@gitbutler/shared/storeUtils";

type AzurePreferences = {
	preferredAzureAccount: Reactive<AzureAccountIdentifier | undefined>;
	azureAccounts: Reactive<AzureAccountIdentifier[]>;
};

/**
 * Return the preferred Azure DevOps account for the given project ID, based on
 * the known Azure DevOps accounts in the application settings and the
 * project's preferred forge user.
 */
export function usePreferredAzureAccount(projectId: Reactive<string>): AzurePreferences {
	const azureUserService = inject(AZURE_USER_SERVICE);
	const projectsService = inject(PROJECTS_SERVICE);
	const forgeInfoService = inject(FORGE_INFO_SERVICE);
	const azureAccountsResponse = azureUserService.accounts();
	const azureAccounts = $derived(azureAccountsResponse?.response ?? []);

	const projectQuery = $derived(projectsService.getProject(projectId.current));
	const project = $derived(projectQuery.response);
	const forgeInfoQuery = $derived(forgeInfoService.get(projectId.current));
	const repositoryOrganization = $derived.by(() => {
		const forgeInfo = forgeInfoQuery.response;
		return forgeInfo?.name === "azure" ? azureOrganizationFromUrl(forgeInfo.baseUrl) : undefined;
	});
	// A token only works in its own organization, so offer no account until the
	// repository's organization is known, and only accounts from it after.
	const repositoryAccounts = $derived(
		repositoryOrganization === undefined
			? []
			: azureAccounts.filter(
					(account) => account.info.organization.toLowerCase() === repositoryOrganization,
				),
	);
	const preferredUser = $derived.by(() => {
		if (repositoryAccounts.length === 0) {
			return undefined;
		}

		if (
			project === undefined ||
			project.preferred_forge_user === null ||
			project.preferred_forge_user.provider !== "azure"
		) {
			return repositoryAccounts.at(0);
		}

		const preferredForgeUser = project.preferred_forge_user.details;

		return (
			repositoryAccounts.find((account) =>
				isSameAzureAccountIdentifier(account, preferredForgeUser),
			) ?? repositoryAccounts.at(0)
		);
	});

	// The backend refuses to fall back from a saved account that was forgotten or
	// belongs to another forge or organization, and the account picker is disabled with a
	// single account, so save the account shown instead of leaving one that fails.
	// Suppress duplicate writes only while the same stale preference is visible.
	let repair: { projectId: string; saved: ForgeUser; fallback: AzureAccountIdentifier } | undefined;
	$effect(() => {
		const saved = project?.preferred_forge_user;
		const fallback = preferredUser;
		if (
			!project ||
			!saved ||
			!fallback ||
			(saved.provider === "azure" && isSameAzureAccountIdentifier(fallback, saved.details))
		) {
			repair = undefined;
			return;
		}
		if (
			repair?.projectId === project.id &&
			repair.saved.provider === saved.provider &&
			(saved.provider !== "azure" ||
				(repair.saved.provider === "azure" &&
					isSameAzureAccountIdentifier(repair.saved.details, saved.details))) &&
			isSameAzureAccountIdentifier(repair.fallback, fallback)
		)
			return;
		repair = { projectId: project.id, saved, fallback };
		projectsService.updatePreferredForgeUser(project.id, { provider: "azure", details: fallback });
	});

	return {
		preferredAzureAccount: reactive(() => preferredUser),
		azureAccounts: reactive(() => repositoryAccounts),
	};
}

/**
 * Resolve the project's preferred Azure DevOps account and fetch it as a
 * display-ready `ForgeUser`. `user` is `undefined` when no Azure DevOps
 * account is configured.
 *
 * `inject()` runs once at call time, so this must be invoked during
 * component init — not inside a `$derived`.
 */
export function useAzureForgeUser(projectId: Reactive<string>): ForgeUserQuery {
	const azureUserService = inject(AZURE_USER_SERVICE);
	const { preferredAzureAccount } = usePreferredAzureAccount(projectId);
	const userQuery = $derived.by(() => {
		const account = preferredAzureAccount.current;
		if (account === undefined) return undefined;
		return azureUserService.authenticatedUser(account, {
			transform: (result) =>
				result
					? {
							login: result.username,
							name: result.name ?? result.username,
							srcUrl: result.avatarUrl ?? "",
						}
					: undefined,
		});
	});
	return {
		// `get_azure_user` answers `null` when the account's token can't be read.
		user: reactive(() => userQuery?.response ?? undefined),
		isLoading: reactive(() => userQuery?.result.isLoading ?? false),
	};
}
