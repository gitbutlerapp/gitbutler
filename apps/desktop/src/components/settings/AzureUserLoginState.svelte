<script lang="ts">
	import AzureAccountBadge from "$components/forge/AzureAccountBadge.svelte";
	import ReduxResult from "$components/shared/ReduxResult.svelte";
	import { AZURE_USER_SERVICE } from "$lib/forge/azure/azureUserService.svelte";
	import { inject } from "@gitbutler/core/context";
	import { ForgeUserCard } from "@gitbutler/ui-svelte";
	import { QueryStatus } from "@reduxjs/toolkit/query";
	import type { AzureAccountIdentifier } from "@gitbutler/but-sdk";

	type Props = {
		account: AzureAccountIdentifier;
	};

	const { account }: Props = $props();

	const azureUserService = inject(AZURE_USER_SERVICE);

	const [forget, forgetting] = azureUserService.forgetAzureAccount;
	const azureUser = $derived(azureUserService.authenticatedUser(account));

	const isError = $derived(azureUser.result?.status === QueryStatus.rejected);
	const isLoading = $derived(azureUser.result?.status === QueryStatus.pending);

	const username = $derived(account.info.username);
</script>

<ReduxResult result={azureUser.result}>
	{#snippet loading()}
		<ForgeUserCard
			{username}
			avatarUrl={null}
			isError={false}
			isLoading={true}
			onForget={() => forget(account)}
			isForgetLoading={forgetting.current.isLoading}
		>
			{#snippet badge()}
				<AzureAccountBadge {account} />
			{/snippet}
		</ForgeUserCard>
	{/snippet}
	{#snippet error()}
		<ForgeUserCard
			{username}
			avatarUrl={null}
			isError={true}
			isLoading={false}
			onForget={() => forget(account)}
			isForgetLoading={forgetting.current.isLoading}
		>
			{#snippet badge()}
				<AzureAccountBadge {account} />
			{/snippet}
		</ForgeUserCard>
	{/snippet}
	{#snippet children(user)}
		<ForgeUserCard
			username={user?.name ?? username}
			avatarUrl={user?.avatarUrl ?? null}
			email={user?.email ?? username}
			{isError}
			{isLoading}
			onForget={() => forget(account)}
			isForgetLoading={forgetting.current.isLoading}
		>
			{#snippet badge()}
				<AzureAccountBadge {account} />
			{/snippet}
		</ForgeUserCard>
	{/snippet}
</ReduxResult>
