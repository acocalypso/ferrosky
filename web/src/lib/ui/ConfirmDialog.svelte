<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { untrack } from "svelte";
  import Button from "./Button.svelte";
  import type { ConfirmOptions } from "./confirm";
  import Dialog from "./Dialog.svelte";

  type Props = ConfirmOptions & { ondone: (answer: boolean) => void };
  let { title, message, confirmLabel, cancelLabel, closeLabel, danger = false, ondone }: Props =
    $props();

  let open = $state(true);
  let answered = false;

  function done(answer: boolean) {
    if (answered) return;
    answered = true;
    open = false;
    untrack(() => ondone)(answer);
  }

  $effect(() => {
    if (!open) done(false);
  });
</script>

<Dialog bind:open {title} {closeLabel}>
  <p>{message}</p>
  {#snippet actions()}
    <Button data-autofocus onclick={() => done(false)}>{cancelLabel}</Button>
    <Button variant={danger ? "danger" : "primary"} onclick={() => done(true)}>{confirmLabel}</Button>
  {/snippet}
</Dialog>
