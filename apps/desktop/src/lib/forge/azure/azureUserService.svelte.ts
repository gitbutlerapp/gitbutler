import { invalidatesList, providesItem, providesList, ReduxTag } from "$lib/state/tags";
import { InjectionToken } from "@gitbutler/core/context";
import type { BackendApi } from "$lib/state/backendApi";
import type { ReactiveQuery } from "$lib/state/butlerModule";
import type {
	AzureAccountIdentifier,
	AzureAuthMethods,
	AzureAuthStatusResponse,
	AzureAuthenticatedUserSensitive,
} from "@gitbutler/but-sdk";

export const AZURE_USER_SERVICE = new InjectionToken<AzureUserService>("AzureUserService");

export function isSameAzureAccountIdentifier(
	a: AzureAccountIdentifier,
	b: AzureAccountIdentifier,
): boolean {
	return (
		a.type === b.type &&
		a.info.organization.toLowerCase() === b.info.organization.toLowerCase() &&
		a.info.username === b.info.username
	);
}

export type AzureAccountIdentifierType = AzureAccountIdentifier["type"];

type ExhaustiveAzureMap = Record<AzureAccountIdentifierType, true>;

const exhaustiveAzureMap: ExhaustiveAzureMap = {
	pat: true,
	gitCredentialManager: true,
	azureCli: true,
};

function isAzureAccountIdentifierType(text: unknown): text is AzureAccountIdentifierType {
	if (typeof text !== "string") {
		return false;
	}
	return exhaustiveAzureMap[text as AzureAccountIdentifierType] ?? false;
}

// ASCII Unit Separator, used to separate data units within a record or field.
const UNIT_SEP = "\u001F";

export function azureAccountIdentifierToString(account: AzureAccountIdentifier): string {
	return `${account.type}${UNIT_SEP}${account.info.organization}${UNIT_SEP}${account.info.username}`;
}

export function stringToAzureAccountIdentifier(str: string): AzureAccountIdentifier | null {
	const parts = str.split(UNIT_SEP);
	if (parts.length < 2) {
		return null;
	}
	const [type, ...infoParts] = parts;

	if (!isAzureAccountIdentifierType(type)) {
		return null;
	}

	if (infoParts.length < 2) return null;
	// Every kind of account is identified by the same organization and username.
	return { type, info: { organization: infoParts[0]!, username: infoParts[1]! } };
}

/** The account as people read it: who, in which organization. */
export function azureAccountLabel(account: AzureAccountIdentifier): string {
	return `${account.info.username} (${account.info.organization})`;
}

/** The organization of an Azure DevOps repository URL, lowercased like account organizations. */
export function azureOrganizationFromUrl(url: string): string | undefined {
	try {
		const { hostname, pathname } = new URL(url);
		const legacy = hostname.toLowerCase().match(/^([^.]+)\.visualstudio\.com$/);
		const org = legacy ? legacy[1] : pathname.split("/").find((segment) => segment !== "");
		return org ? decodeURIComponent(org).toLowerCase() : undefined;
	} catch {
		return undefined;
	}
}

export class AzureUserService {
	private backendApi: ReturnType<typeof injectBackendEndpoints>;

	constructor(backendApi: BackendApi) {
		this.backendApi = injectBackendEndpoints(backendApi);
	}

	get storeAzurePat() {
		return this.backendApi.endpoints.storeAzurePat.useMutation();
	}

	get signInWithGitCredentialManager() {
		return this.backendApi.endpoints.signInAzureWithGitCredentialManager.useMutation();
	}

	get signInWithAzureCli() {
		return this.backendApi.endpoints.signInAzureWithCli.useMutation();
	}

	/** Which external sign-in methods this machine has. */
	authMethods() {
		return this.backendApi.endpoints.azureAuthMethods.useQuery();
	}

	get forgetAzureAccount() {
		return this.backendApi.endpoints.forgetAzureAccount.useMutation();
	}

	authenticatedUser<T = AzureAuthenticatedUserSensitive | null>(
		account: AzureAccountIdentifier,
		options?: { transform?: (result: AzureAuthenticatedUserSensitive | null) => T },
	): ReactiveQuery<T> {
		return this.backendApi.endpoints.getAzureUser.useQuery({ account }, options);
	}

	accounts() {
		return this.backendApi.endpoints.listKnownAzureAccounts.useQuery();
	}

	deleteAllAzureAccounts() {
		return this.backendApi.endpoints.clearAllAzureAccounts.useMutation();
	}
}

function injectBackendEndpoints(api: BackendApi) {
	return api.injectEndpoints({
		endpoints: (build) => ({
			forgetAzureAccount: build.mutation<void, AzureAccountIdentifier>({
				extraOptions: {
					command: "forget_azure_account",
					actionName: "Forget Azure DevOps Account",
				},
				query: (account) => ({
					account,
				}),
				invalidatesTags: [
					providesList(ReduxTag.AzureUserList),
					invalidatesList(ReduxTag.PullRequests),
					invalidatesList(ReduxTag.Checks),
				],
			}),
			getAzureUser: build.query<
				AzureAuthenticatedUserSensitive | null,
				{ account: AzureAccountIdentifier }
			>({
				extraOptions: {
					command: "get_azure_user",
				},
				query: (args) => args,
				// Also tagged with the account list, so replacing a token refetches the profile.
				providesTags: (_result, _error, { account }) => [
					providesList(ReduxTag.AzureUserList),
					...providesItem(
						ReduxTag.ForgeUser,
						`azure:${account.type}:${account.info.organization}:${account.info.username}`,
					),
				],
			}),
			listKnownAzureAccounts: build.query<AzureAccountIdentifier[], void>({
				extraOptions: {
					command: "list_known_azure_accounts",
				},
				query: () => ({}),
				providesTags: [providesList(ReduxTag.AzureUserList)],
			}),
			clearAllAzureAccounts: build.mutation<void, void>({
				extraOptions: {
					command: "clear_all_azure_tokens",
					actionName: "Clear All Azure DevOps Accounts",
				},
				query: () => ({}),
				invalidatesTags: [
					providesList(ReduxTag.AzureUserList),
					invalidatesList(ReduxTag.PullRequests),
					invalidatesList(ReduxTag.Checks),
				],
			}),
			azureAuthMethods: build.query<AzureAuthMethods, void>({
				extraOptions: {
					command: "azure_auth_methods",
				},
				query: () => ({}),
			}),
			signInAzureWithGitCredentialManager: build.mutation<
				AzureAuthStatusResponse,
				{ organization: string }
			>({
				extraOptions: {
					command: "sign_in_azure_with_git_credential_manager",
					actionName: "Sign In to Azure DevOps with Git Credential Manager",
				},
				query: (args) => args,
				invalidatesTags: [
					providesList(ReduxTag.AzureUserList),
					invalidatesList(ReduxTag.PullRequests),
					invalidatesList(ReduxTag.Checks),
				],
			}),
			signInAzureWithCli: build.mutation<AzureAuthStatusResponse, { organization: string }>({
				extraOptions: {
					command: "sign_in_azure_with_cli",
					actionName: "Sign In to Azure DevOps with the Azure CLI",
				},
				query: (args) => args,
				invalidatesTags: [
					providesList(ReduxTag.AzureUserList),
					invalidatesList(ReduxTag.PullRequests),
					invalidatesList(ReduxTag.Checks),
				],
			}),
			storeAzurePat: build.mutation<
				AzureAuthStatusResponse,
				{ organization: string; accessToken: string }
			>({
				extraOptions: {
					command: "store_azure_pat",
					actionName: "Store Azure DevOps Personal Access Token",
				},
				query: (args) => args,
				invalidatesTags: [
					providesList(ReduxTag.AzureUserList),
					invalidatesList(ReduxTag.PullRequests),
					invalidatesList(ReduxTag.Checks),
				],
			}),
		}),
	});
}
