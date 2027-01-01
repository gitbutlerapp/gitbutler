<script lang="ts">
	import AzureUserLoginState from "$components/settings/AzureUserLoginState.svelte";
	import ReduxResult from "$components/shared/ReduxResult.svelte";
	import azureLogoSvg from "$lib/assets/unsized-logos/azure.svg?raw";
	import { parseQueryError } from "$lib/error/error";
	import { AZURE_USER_SERVICE } from "$lib/forge/azure/azureUserService.svelte";
	import { OnboardingEvent, POSTHOG_WRAPPER } from "$lib/telemetry/posthog";
	import { inject } from "@gitbutler/core/context";

	import { AddForgeAccountButton, Button, CardGroup, Link, Textbox } from "@gitbutler/ui-svelte";
	import { fade } from "svelte/transition";

	type Flow = "gitCredentialManager" | "azureCli" | "pat";

	const azureUserService = inject(AZURE_USER_SERVICE);
	const posthog = inject(POSTHOG_WRAPPER);

	const [storePat, storePatResult] = azureUserService.storeAzurePat;
	const [signInWithGcm, signInWithGcmResult] = azureUserService.signInWithGitCredentialManager;
	const [signInWithCli, signInWithCliResult] = azureUserService.signInWithAzureCli;
	const accounts = azureUserService.accounts();
	const authMethods = azureUserService.authMethods();
	let refetchingAccounts = $state(false);

	let showingFlow = $state<Flow>();

	let organizationInput = $state<string>();
	let tokenInput = $state<string>();
	let flowError = $state<string>();

	const signingIn = $derived(
		storePatResult.current.isLoading ||
			signInWithGcmResult.current.isLoading ||
			signInWithCliResult.current.isLoading,
	);

	const menuItems = $derived.by(() => {
		const available = authMethods.response;
		return [
			...(available?.gitCredentialManager
				? [
						{
							label: "Sign in with Git Credential Manager (recommended)",
							icon: "git" as const,
							onclick: () => startFlow("gitCredentialManager"),
						},
					]
				: []),
			...(available?.azureCli
				? [
						{
							label: "Sign in with the Azure CLI",
							icon: "terminal" as const,
							onclick: () => startFlow("azureCli"),
						},
					]
				: []),
			{
				label: "Add Personal Access Token",
				icon: "lock-auth" as const,
				onclick: () => startFlow("pat"),
			},
		];
	});

	function cleanupFlow() {
		showingFlow = undefined;
		organizationInput = undefined;
		tokenInput = undefined;
		flowError = undefined;
	}

	// Loading can fail transiently, so retrying must never touch stored credentials.
	async function refetchAccounts() {
		refetchingAccounts = true;
		try {
			await accounts.result.refetch();
		} finally {
			refetchingAccounts = false;
		}
	}

	function startFlow(flow: Flow) {
		flowError = undefined;
		showingFlow = flow;
	}

	async function storeAzurePat() {
		if (!organizationInput || !tokenInput) return;
		flowError = undefined;
		try {
			await storePat({ organization: organizationInput, accessToken: tokenInput });
			posthog.captureOnboarding(OnboardingEvent.AzureStorePat);
			cleanupFlow();
		} catch (err: any) {
			console.error("Failed to store Azure DevOps personal access token:", err);
			flowError =
				"Invalid organization or token, or a network error. Check the token belongs to this organization and hasn't expired.";
			posthog.captureOnboarding(OnboardingEvent.AzureStorePatFailed);
		}
	}

	async function signIn(method: "gitCredentialManager" | "azureCli") {
		if (!organizationInput) return;
		flowError = undefined;
		const signInWith = method === "gitCredentialManager" ? signInWithGcm : signInWithCli;
		try {
			await signInWith({ organization: organizationInput });
			posthog.captureOnboarding(OnboardingEvent.AzureSignIn, undefined, { method });
			cleanupFlow();
		} catch (err: unknown) {
			console.error(`Failed to sign in to Azure DevOps with ${method}:`, err);
			flowError = parseQueryError(err).message;
			posthog.captureOnboarding(OnboardingEvent.AzureSignInFailed, err, { method });
		}
	}

	function submit() {
		if (showingFlow === "pat") {
			storeAzurePat();
		} else if (showingFlow) {
			signIn(showingFlow);
		}
	}
</script>

<div class="stack-v gap-8">
	<CardGroup>
		<ReduxResult result={accounts.result}>
			<!-- IF ERROR -->
			{#snippet error()}
				<CardGroup.Item>
					{#snippet title()}
						Failed to load Azure DevOps accounts
					{/snippet}
					<Button style="pop" onclick={refetchAccounts} loading={refetchingAccounts}
						>Try again</Button
					>
				</CardGroup.Item>
			{/snippet}

			<!-- ADD ACCOUNT(S) LIST -->
			{#snippet children(accounts)}
				{@const noAccounts = accounts.length === 0}
				{#each accounts as account}
					<AzureUserLoginState {account} />
				{/each}

				<CardGroup.Item background={accounts.length > 0 ? "var(--bg-2)" : undefined}>
					{#snippet iconSide()}
						<div class="icon-wrapper__logo">
							{@html azureLogoSvg}
						</div>
					{/snippet}

					{#snippet title()}
						Azure DevOps
					{/snippet}

					{#snippet caption()}
						Allows you to create Pull Requests
					{/snippet}

					{#snippet actions()}
						{@render addProfileButton(noAccounts)}
					{/snippet}
				</CardGroup.Item>
			{/snippet}
		</ReduxResult>
	</CardGroup>

	<!-- SIGN-IN FLOWS -->
	{#if showingFlow}
		<div in:fade={{ duration: 100 }}>
			<CardGroup>
				<CardGroup.Item>
					{#snippet title()}
						{#if showingFlow === "gitCredentialManager"}
							Sign in with Git Credential Manager
						{:else if showingFlow === "azureCli"}
							Sign in with the Azure CLI
						{:else}
							Add Personal Access Token
						{/if}
					{/snippet}

					{#snippet caption()}
						{#if showingFlow === "gitCredentialManager"}
							Uses the sign-in Git already has for this organization. If there is none, Git
							Credential Manager opens its own sign-in window. GitButler stores no token.
						{:else if showingFlow === "azureCli"}
							Uses your current <code>az login</code>. GitButler asks the Azure CLI for a token when
							it needs one and stores none.
						{:else}
							Requires the Code (Read & write) scope, and Build (Read) to show pipeline checks.
							Create one under User settings → Personal access tokens in your organization.
							<br />
							<Link
								href="https://learn.microsoft.com/azure/devops/organizations/accounts/use-personal-access-tokens-to-authenticate"
								>Learn how on learn.microsoft.com</Link
							>
						{/if}
					{/snippet}

					<Textbox
						label="Organization"
						size="large"
						value={organizationInput}
						placeholder="your-organization or https://dev.azure.com/your-organization"
						oninput={(value) => (organizationInput = value)}
						error={showingFlow === "pat" ? undefined : flowError}
					/>
					{#if showingFlow === "pat"}
						<Textbox
							label="Personal access token"
							size="large"
							type="password"
							value={tokenInput}
							placeholder="••••••••••••••••••••••••••••••••••••"
							oninput={(value) => (tokenInput = value)}
							error={flowError}
						/>
					{/if}
				</CardGroup.Item>
				<CardGroup.Item>
					<div class="flex justify-end gap-6">
						<Button style="gray" kind="outline" onclick={cleanupFlow}>Cancel</Button>
						<Button
							style="pop"
							disabled={!organizationInput || (showingFlow === "pat" && !tokenInput)}
							loading={signingIn}
							onclick={submit}
						>
							{showingFlow === "pat" ? "Add account" : "Sign in"}
						</Button>
					</div>
				</CardGroup.Item>
			</CardGroup>
		</div>
	{/if}
</div>

<p class="text-12 text-body azure-integration-settings__text">
	🔒 Personal access tokens are persisted locally in your OS Keychain / Credential Manager. Git
	Credential Manager and the Azure CLI keep their own sign-ins.
</p>

{#snippet addProfileButton(noAccounts: boolean)}
	<AddForgeAccountButton
		{noAccounts}
		disabled={showingFlow !== undefined}
		loading={signingIn}
		{menuItems}
	/>
{/snippet}

<style lang="postcss">
	.icon-wrapper__logo {
		width: 28px;
		height: 28px;
	}

	.azure-integration-settings__text {
		color: var(--text-2);
	}
</style>
