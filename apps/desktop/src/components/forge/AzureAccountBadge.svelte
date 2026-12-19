<script lang="ts">
	import { Badge } from "@gitbutler/ui-svelte";
	import type { AzureAccountIdentifier } from "@gitbutler/but-sdk";

	type Props = {
		account: AzureAccountIdentifier;
		class?: string;
	};

	const { account, class: className }: Props = $props();

	export function badgeText(account: AzureAccountIdentifier): string | null {
		return account.info.organization;
	}

	export function tooltipText(account: AzureAccountIdentifier): string {
		const organization = `dev.azure.com/${account.info.organization}`;
		switch (account.type) {
			case "pat":
				return `Personal access token for ${organization}`;
			case "gitCredentialManager":
				return `Signed in to ${organization} through Git Credential Manager`;
			case "azureCli":
				return `Signed in to ${organization} through the Azure CLI`;
		}
	}
</script>

<Badge class={className} tooltip={tooltipText(account)}>
	{badgeText(account)}
</Badge>
