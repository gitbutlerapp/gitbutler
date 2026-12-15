<script lang="ts">
	import AzureUserLoginState from "$components/settings/AzureUserLoginState.svelte";
	import ReduxResult from "$components/shared/ReduxResult.svelte";
	import azureLogoSvg from "$lib/assets/unsized-logos/azure.svg?raw";
	import { AZURE_USER_SERVICE } from "$lib/forge/azure/azureUserService.svelte";
	import { OnboardingEvent, POSTHOG_WRAPPER } from "$lib/telemetry/posthog";
	import { inject } from "@gitbutler/core/context";

	import { AddForgeAccountButton, Button, CardGroup, Link, Textbox } from "@gitbutler/ui-svelte";
	import { fade } from "svelte/transition";

	const azureUserService = inject(AZURE_USER_SERVICE);
	const posthog = inject(POSTHOG_WRAPPER);

	const [storePat, storePatResult] = azureUserService.storeAzurePat;
	const accounts = azureUserService.accounts();
	let refetchingAccounts = $state(false);

	let showingFlow = $state<"pat">();

	let organizationInput = $state<string>();
	let tokenInput = $state<string>();
	let tokenError = $state<string>();

	function cleanupPatFlow() {
		showingFlow = undefined;
		organizationInput = undefined;
		tokenInput = undefined;
		tokenError = undefined;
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

	function startPatFlow() {
		showingFlow = "pat";
	}

	async function storeAzurePat() {
		if (!organizationInput || !tokenInput) return;
		tokenError = undefined;
		try {
			await storePat({ organization: organizationInput, accessToken: tokenInput });
			posthog.captureOnboarding(OnboardingEvent.AzureStorePat);
			cleanupPatFlow();
		} catch (err: any) {
			console.error("Failed to store Azure DevOps personal access token:", err);
			tokenError =
				"Invalid organization or token, or a network error. Check the token belongs to this organization and hasn't expired.";
			posthog.captureOnboarding(OnboardingEvent.AzureStorePatFailed);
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

	<!-- PERSONAL ACCESS TOKEN FLOW -->
	{#if showingFlow === "pat"}
		<div in:fade={{ duration: 100 }}>
			<CardGroup>
				<CardGroup.Item>
					{#snippet title()}
						Add Personal Access Token
					{/snippet}

					{#snippet caption()}
						Requires the Code (Read & write) scope, and Build (Read) to show pipeline checks. Create
						one under User settings → Personal access tokens in your organization.
						<br />
						<Link
							href="https://learn.microsoft.com/azure/devops/organizations/accounts/use-personal-access-tokens-to-authenticate"
							>Learn how on learn.microsoft.com</Link
						>
					{/snippet}

					<Textbox
						label="Organization"
						size="large"
						value={organizationInput}
						placeholder="your-organization or https://dev.azure.com/your-organization"
						oninput={(value) => (organizationInput = value)}
					/>
					<Textbox
						label="Personal access token"
						size="large"
						type="password"
						value={tokenInput}
						placeholder="••••••••••••••••••••••••••••••••••••"
						oninput={(value) => (tokenInput = value)}
						error={tokenError}
					/>
				</CardGroup.Item>
				<CardGroup.Item>
					<div class="flex justify-end gap-6">
						<Button style="gray" kind="outline" onclick={cleanupPatFlow}>Cancel</Button>
						<Button
							style="pop"
							disabled={!organizationInput || !tokenInput}
							loading={storePatResult.current.isLoading}
							onclick={storeAzurePat}
						>
							Add account
						</Button>
					</div>
				</CardGroup.Item>
			</CardGroup>
		</div>
	{/if}
</div>

<p class="text-12 text-body azure-integration-settings__text">
	🔒 Credentials are persisted locally in your OS Keychain / Credential Manager.
</p>

{#snippet addProfileButton(noAccounts: boolean)}
	<AddForgeAccountButton
		{noAccounts}
		disabled={showingFlow !== undefined}
		loading={storePatResult.current.isLoading}
		menuItems={[{ label: "Add Personal Access Token", icon: "lock-auth", onclick: startPatFlow }]}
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
