<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Test fixture: components that need snippets. */
  import Button from "./Button.svelte";
  import Dialog from "./Dialog.svelte";
  import NumberInput from "./NumberInput.svelte";
  import Tabs from "./Tabs.svelte";

  interface Props {
    kind: "dialog" | "button" | "tabs" | "number";
    busy?: boolean;
    disabledReason?: string;
    onclick?: () => void;
    onclose?: () => void;
    onchange?: (id: string) => void;
  }
  let { kind, busy = false, disabledReason, onclick, onclose, onchange }: Props = $props();
  let open = $state(false);
</script>

{#if kind === "button"}
  <Button {busy} {disabledReason} {onclick}>Park</Button>
{:else if kind === "number"}
  <section>
    <details>
      <summary>Options</summary>
      <NumberInput label="Exposure" value={2} max={60} invalidText="Not a number" />
    </details>
    <Button variant="primary" {onclick}>Start</Button>
  </section>
{:else if kind === "dialog"}
  <Button onclick={() => (open = true)}>Open</Button>
  <Dialog bind:open title="Settings" closeLabel="Close" {busy} {onclose}>
    <p>Body</p>
  </Dialog>
{:else}
  <Tabs
    label="Device"
    {onchange}
    tabs={[
      { id: "a", label: "A" },
      { id: "b", label: "B", disabled: true },
      { id: "c", label: "C" },
    ]}
  >
    {#snippet children(id)}<p>Panel {id}</p>{/snippet}
  </Tabs>
{/if}
