<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The user's own name for a device, with the way back to the name of its driver. */
  import { api, unwrap } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { Button, Dialog, TextInput } from "$ui";
  import type { Kind } from "./kinds";
  import { blocked } from "./live.svelte";

  interface Props {
    kind: Kind;
    deviceId: string;
    /** The own name, when the device has one. */
    own: string | null;
    /** The name of the driver, when it is known. */
    driver?: string | null | undefined;
    onclose: () => void;
  }
  let { kind, deviceId, own, driver, onclose }: Props = $props();

  // svelte-ignore state_referenced_locally
  let name = $state(own ?? "");
  let busy = $state(false);
  let failure = $state<unknown>(null);
  const wanted = $derived(name.trim());
  const reason = $derived(blocked());

  async function save(next: string | null) {
    if (busy) return;
    busy = true;
    failure = null;
    try {
      await unwrap(api.PUT("/devices/names", { body: { deviceId, name: next } }));
      onclose();
    } catch (error) {
      failure = error;
    } finally {
      busy = false;
    }
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (wanted && wanted !== own && !reason) void save(wanted);
  }
</script>

<Dialog open title={t("equipment.name.title", { device: t(`equipment.kind.${kind}`) })} closeLabel={t("equipment.close")} {busy} {onclose}>
  <form onsubmit={submit}>
    <TextInput
      label={t("equipment.name.own")}
      bind:value={name}
      name="device-name"
      autocomplete="off"
      maxlength={64}
      placeholder={driver ?? ""}
      help={t("equipment.name.help")}
      {...failure ? { error: problemText(failure) } : {}}
    />
    {#if own && driver}<p class="muted">{t("equipment.name.driver", { name: driver })}</p>{/if}
    <Button type="submit" variant="primary" block {busy} disabled={!wanted || wanted === own} {...reason ? { disabledReason: reason } : {}}>
      {t("equipment.name.save")}
    </Button>
    {#if own}
      <Button block disabled={busy} {...reason ? { disabledReason: reason } : {}} onclick={() => void save(null)}>{t("equipment.name.reset")}</Button>
    {/if}
  </form>
</Dialog>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--color-ink-muted);
  }
</style>
