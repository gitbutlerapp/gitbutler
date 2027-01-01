<script lang="ts">
	import { Badge } from "@gitbutler/ui-svelte";
	import type { AzureAccountIdentifier } from "@gitbutler/but-sdk";

	type Props = {
		account: AzureAccountIdentifier;
		class?: string;
	};

	const { account, class: className }: Props = $props();

	export function badgeText(account: AzureAccountIdentifier): string | null {
		switch (account.type) {
			case "pat":
				return account.info.organization;
		}
	}

	export function tooltipText(account: AzureAccountIdentifier): string {
		switch (account.type) {
			case "pat":
				return `Personal access token for dev.azure.com/${account.info.organization}`;
		}
	}
</script>

<Badge class={className} tooltip={tooltipText(account)}>
	{badgeText(account)}
</Badge>
