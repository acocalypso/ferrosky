<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Choose the adjuster and where it is connected. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, Segmented, Select, TextInput } from "$ui";
  import { addressOf, choiceOf, nameOf, optionOf, usesNetwork, type Adjuster, type Kind } from "./adjuster";

  interface Props {
    dto: Adjuster;
    /** Why nothing can be saved now. */
    reason: string | undefined;
    busy: boolean;
    onsave: (request: Schemas["PolarAdjusterConfigRequest"], connect: boolean) => void;
    oncancel: () => void;
  }
  let { dto, reason, busy, onsave, oncancel }: Props = $props();

  // The form starts from what was configured when it opened.
  // svelte-ignore state_referenced_locally
  const choice = $state(choiceOf(dto));
  const option = $derived(optionOf(dto, choice.kind));
  const network = $derived(option ? usesNetwork(choice, option) : false);
  const address = $derived(addressOf(choice, option));
  const motors = $derived(choice.kind !== "none");
  const external = $derived(choice.kind === "external");
  // Another program connects by itself.
  const connect = $derived(motors && !external);

  const ports = resource((signal) => unwrap(api.GET("/system/serial-ports", { signal })));
  const portOptions = $derived.by(() => {
    const list = (ports.data?.items ?? []).map((p) => {
      const what = p.product ?? p.manufacturer;
      return { value: p.name, label: what ? `${p.name} (${what})` : p.name };
    });
    // A port that is not plugged in now stays chosen.
    if (choice.port && !list.some((p) => p.value === choice.port)) {
      list.push({ value: choice.port, label: choice.port });
    }
    return list;
  });

  const save = () => {
    if (address === null) return;
    onsave(
      { kind: choice.kind, address, ...(choice.kind !== dto.kind ? { automatic: motors } : {}) },
      connect,
    );
  };
</script>

<Select
  label={t("polar.adjuster.device")}
  options={[
    ...dto.available.map((o) => ({ value: o.kind, label: nameOf(o) })),
    { value: "none", label: t("polar.adjuster.byHand") },
  ]}
  value={choice.kind}
  onchange={(kind) => (choice.kind = kind as Kind)}
  placeholder={t("polar.adjuster.device")}
  closeLabel={t("guiding.close")}
  emptyText=""
/>
{#if external}<p>{t("polar.adjuster.external.hint")}</p>{/if}
{#if option?.serial && option.network}
  <Segmented
    label={t("polar.adjuster.connection")}
    options={[
      { value: "usb", label: t("polar.adjuster.usb") },
      { value: "network", label: t("polar.adjuster.network") },
    ]}
    value={choice.network ? "network" : "usb"}
    onchange={(value) => (choice.network = value === "network")}
  />
{/if}
{#if option && network}
  <TextInput
    label={t("polar.adjuster.address")}
    placeholder={option.defaultAddress ?? "192.168.4.1"}
    bind:value={choice.host}
  />
{:else if option?.serial}
  {#if ports.data && portOptions.length === 0}
    <p>{t("polar.adjuster.noPorts")}</p>
  {:else}
    <Select
      label={t("polar.adjuster.port")}
      options={portOptions}
      bind:value={choice.port}
      placeholder={t("polar.adjuster.portChoose")}
      closeLabel={t("guiding.close")}
      emptyText={t("polar.adjuster.noPorts")}
    />
  {/if}
{/if}
<div class="row">
  <Button
    variant="primary"
    explain
    {busy}
    disabledReason={reason ?? (address === null ? t("polar.adjuster.addressMissing") : undefined)}
    onclick={save}
  >
    {connect ? t("polar.adjuster.saveConnect") : t("polar.adjuster.save")}
  </Button>
  <Button onclick={oncancel}>{t("guiding.cancel")}</Button>
</div>

<style>
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
  }
</style>
