import {
	AZURE_USER_SERVICE,
	isSameAzureAccountIdentifier,
} from "$lib/forge/azure/azureUserService.svelte";
import { PROJECTS_SERVICE } from "$lib/project/projectsService";
import { inject } from "@gitbutler/core/context";
import { reactive } from "@gitbutler/shared/reactiveUtils.svelte";
import type { ForgeUserQuery } from "$lib/forge/interface/types";
import type { AzureAccountIdentifier } from "@gitbutler/but-sdk";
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
	const azureAccountsResponse = azureUserService.accounts();
	const azureAccounts = $derived(azureAccountsResponse?.response ?? []);

	const projectQuery = $derived(projectsService.getProject(projectId.current));
	const project = $derived(projectQuery.response);
	const preferredUser = $derived.by(() => {
		if (azureAccounts.length === 0) {
			return undefined;
		}

		if (
			project === undefined ||
			project.preferred_forge_user === null ||
			project.preferred_forge_user.provider !== "azure"
		) {
			return azureAccounts.at(0);
		}

		const preferredForgeUser = project.preferred_forge_user.details;

		return (
			azureAccounts.find((account) => isSameAzureAccountIdentifier(account, preferredForgeUser)) ??
			azureAccounts.at(0)
		);
	});

	return {
		preferredAzureAccount: reactive(() => preferredUser),
		azureAccounts: reactive(() => azureAccounts),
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
		user: reactive(() => userQuery?.response),
		isLoading: reactive(() => userQuery?.result.isLoading ?? false),
	};
}
