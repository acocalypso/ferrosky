<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Every device found for one slot, with a rescan. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Dialog, ErrorState, Skeleton } from "$ui";
  import AlpacaAddress from "./AlpacaAddress.svelte";
  import { GUIDER_SOURCES, pathOf, type Kind } from "./kinds";
  import { blocked, fail } from "./live.svelte";

  interface Props {
    kind: Kind;
    /** Another title, when the device is for another instance. */
    title?: string;
    chosen: string | null | undefined;
    onchoose: (deviceId: string | null) => void;
    onclose: () => void;
    /** Gives the chosen device an own name. */
    onrename?: () => void;
  }
  let { kind, title, chosen, onchoose, onclose, onrename }: Props = $props();

  const available = resource(
    async (signal) => {
      if (kind === "guider") return { items: [] as Schemas["DeviceDescriptorDto"][] };
      return await unwrap(api.GET("/devices/{kind}/available", { params: { path: { kind: pathOf(kind) } }, signal }));
    },
    { topics: ["device.availableChanged", "device.namesChanged"] },
  );

  const backend = (id: string) => ({ onstep: "OnStep", ascom: "ASCOM", alpaca: "ASCOM Alpaca", indi: "INDI" })[id] ?? id;
  /** A port that only may lead to the device says so. */
  const labelOf = (item: Schemas["DeviceDescriptorDto"]) =>
    item.unverified ? t("equipment.maybe", { name: item.displayName, driver: backend(item.backend) }) : item.displayName;

  let scanning = $state(false);
  let scanned = $state.raw<Schemas["DeviceDescriptorDto"][] | null>(null);
  const items = $derived(scanned ?? (available.data?.items as Schemas["DeviceDescriptorDto"][] | undefined));
  const reason = $derived(blocked());
  const guiders = $derived(GUIDER_SOURCES.filter((s) => s !== "simulator" || session.capabilities?.simulatorEnabled));

  async function rescan() {
    scanning = true;
    try {
      const answer = await unwrap(api.POST("/devices/{kind}/rescan", { params: { path: { kind: pathOf(kind) } } }));
      scanned = answer.items as Schemas["DeviceDescriptorDto"][];
    } catch (error) {
      fail(error);
    } finally {
      scanning = false;
    }
  }

  // The daemon only lists what a search has found: search once when it has nothing yet.
  let searched = false;
  $effect(() => {
    if (searched || kind === "guider" || available.data?.items.length !== 0 || reason) return;
    searched = true;
    void rescan();
  });
</script>

<Dialog open title={title ?? t("equipment.chooseTitle", { device: t(`equipment.kind.${kind}`) })} closeLabel={t("equipment.close")} {onclose}>
  {#if !title}<p class="muted">{t(session.can("admin") ? "equipment.chooseSaves" : "equipment.chooseNotSaved")}</p>{/if}
  {#if kind === "guider"}
    {#each guiders as source (source)}
      <Button block variant={chosen === `guider:${source}` ? "primary" : "secondary"} {...reason ? { disabledReason: reason } : {}} onclick={() => onchoose(`guider:${source}`)}>{t(`equipment.guider.${source}`)}</Button>
    {/each}
  {:else}
    <Button block icon="search" busy={scanning} {...reason ? { disabledReason: reason } : {}} onclick={rescan}>{t("equipment.rescan")}</Button>
    {#if items}
      {#if items.length === 0}<p role="status">{t("equipment.noDevicesFound")}</p>{/if}
      {#each items as item (item.id)}
        <Button block variant={chosen === item.id ? "primary" : "secondary"} {...item.claimedBy ? { disabledReason: t("equipment.inUseBy", { instance: item.claimedBy.instance }) } : reason ? { disabledReason: reason } : {}} onclick={() => onchoose(item.id)}>
          <span class="item">{labelOf(item)}{#if item.unverified}<small>{t("equipment.maybeHelp")}</small>{/if}<small>{backend(item.backend)}{item.claimedBy ? ` · ${t("equipment.inUseBy", { instance: item.claimedBy.instance })}` : ""}</small></span>
        </Button>
      {/each}
    {:else if available.error}
      <ErrorState title={t("equipment.loadFailed")} message={problemText(available.error)} retryLabel={t("equipment.retry")} onretry={() => void available.reload()} />
    {:else}
      <Skeleton label={t("equipment.loading")} />
    {/if}
    <!-- The servers belong to the profile of this instance, not to that of another one. -->
    {#if !title}<AlpacaAddress {kind} onchanged={rescan} />{/if}
  {/if}
  {#if onrename}
    <Button block onclick={onrename}>{t("equipment.name.rename")}</Button>
  {/if}
  {#if chosen && session.can("admin")}
    <Button block variant="ghost" onclick={() => onchoose(null)}>{t("equipment.noDevice")}</Button>
  {/if}
</Dialog>

<style>
  .muted {
    color: var(--color-ink-muted);
  }
  .item {
    display: flex;
    flex-direction: column;
    overflow-wrap: anywhere;
  }
  small {
    font-weight: var(--weight-body);
  }
</style>
