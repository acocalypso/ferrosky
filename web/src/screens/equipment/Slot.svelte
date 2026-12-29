<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One slot of the profile: what is chosen, whether it is connected and one live value. */
  import { api, unwrap } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Icon, confirm } from "$ui";
  import DeviceDialog from "./DeviceDialog.svelte";
  import { guiderSource, ICON, pathOf, type Kind } from "./kinds";
  import { connect, disconnect, rig } from "./rig.svelte";

  interface Props {
    kind: Kind;
    connected: boolean;
    faulted: boolean;
    /** The connected device's name, when the daemon knows it. */
    name: string | null | undefined;
    chosen: string | null | undefined;
    value: string;
    lastError: string | null | undefined;
    inUse: boolean;
    reason: string | undefined;
    /** Saves the choice in the profile; `false` keeps the dialog result unsaved. */
    onchoose: (deviceId: string | null) => Promise<boolean>;
    onshow: () => void;
  }
  let { kind, connected, faulted, name, chosen, value, lastError, inUse, reason, onchoose, onshow }: Props = $props();

  const found = resource(
    async (signal) =>
      kind === "guider"
        ? null
        : await unwrap(api.GET("/devices/{kind}/available", { params: { path: { kind: pathOf(kind) } }, signal })),
    { topics: ["device.availableChanged"] },
  );
  let choosing = $state(false);

  const chosenName = $derived.by(() => {
    if (!chosen) return null;
    const source = guiderSource(chosen);
    if (kind === "guider" && source) return t(`equipment.guider.${source}`);
    return found.data?.items.find((d) => d.id === chosen)?.displayName ?? driverName(chosen);
  });
  /** Until a search has found the device, name its driver instead of the technical id. */
  function driverName(id: string): string {
    const [driver = "", ...rest] = id.split(":");
    if (driver === "sim") return t("equipment.driver.sim");
    const readable = rest.join(":");
    // The address of the server says more than the number of the device on it.
    if (driver === "alpaca") return ["Alpaca", /:\/\/([^/]+)/.exec(readable)?.[1]].filter(Boolean).join(", ");
    return readable ? `${readable} (${driver.toUpperCase()})` : id;
  }
  const label = $derived(t(`equipment.kind.${kind}`));
  const busy = $derived(rig.busy[kind] === true);
  const error = $derived(rig.errors[kind]);
  const extra = $derived(reason ? { disabledReason: reason } : {});

  async function toggle() {
    if (!connected) return connect(kind, chosen);
    if (
      inUse &&
      !(await confirm({
        title: t("equipment.disconnectQuestion", { device: label }),
        message: t("equipment.disconnectBusyDetail"),
        confirmLabel: t("equipment.disconnect"),
        cancelLabel: t("equipment.keepConnected"),
        closeLabel: t("equipment.close"),
        danger: true,
      }))
    )
      return;
    return disconnect(kind);
  }

  async function choose(deviceId: string | null) {
    choosing = false;
    delete rig.errors[kind];
    try {
      const saved = await onchoose(deviceId);
      if (deviceId) await connect(kind, deviceId);
      if (!saved) return;
      void found.reload();
    } catch (e) {
      rig.errors[kind] = e;
    }
  }
</script>

<li class={["slot", connected && "connected"]} data-kind={kind}>
  <Icon name={ICON[kind]} />
  {#snippet info()}
    <span class="title">
      <span class={[connected && "link"]}>{label}</span>
      {#if faulted}<Badge label={t("equipment.fault")} tone="danger" />
      {:else if connected}<span class="ok"><Icon name="check" size={18} /><span class="sr-only">{t("equipment.connected")}</span></span>
      {:else if busy}<Badge label={t("equipment.connecting")} tone="attention" />{/if}
    </span>
    {#if connected && value}<strong class="tabular">{value}</strong>{/if}
    <span class="name">{connected ? (name ?? chosenName ?? "") : (chosenName ?? t("equipment.noDevice"))}</span>
    {#if error}<span class="error" role="alert">{problemText(error)}</span>
    {:else if faulted && lastError}<span class="error">{lastError}</span>{/if}
  {/snippet}
  {#if connected}
    <button type="button" class="info" onclick={onshow}>{@render info()}</button>
  {:else}
    <div class="info">{@render info()}</div>
    <Button
      variant={chosen ? "ghost" : "secondary"}
      aria-label={t(chosen ? "equipment.changeDevice" : "equipment.chooseDevice", { device: label })}
      {...extra}
      onclick={() => (choosing = true)}
    >
      {t(chosen ? "equipment.change" : "equipment.choose")}
    </Button>
  {/if}
  {#if connected || chosen}
    <Button variant={connected ? "ghost" : "secondary"} {busy} {...extra} aria-label={t(connected ? "equipment.disconnectNamed" : "equipment.connectNamed", { device: label })} onclick={toggle}>
      {t(connected ? "equipment.disconnect" : "equipment.connect")}
    </Button>
  {/if}
</li>

{#if choosing}
  <DeviceDialog {kind} {chosen} onchoose={choose} onclose={() => (choosing = false)} />
{/if}

<style>
  .slot {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-width: 0;
    padding: var(--space-2);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-control);
    background: var(--color-surface);
  }
  /* room for the name of the device on a phone */
  .slot :global(.fs-ghost) {
    padding-inline: var(--space-2);
  }
  .slot :global(.fs-secondary) {
    padding-inline: var(--space-3);
  }
  .connected > :global(svg) {
    color: var(--color-accent);
  }
  .connected:focus-within,
  .connected:hover {
    border-color: var(--color-line);
  }
  .connected :global(.fs-ghost) {
    font-size: var(--text-caption);
    font-weight: var(--weight-body);
    color: var(--color-ink-muted);
  }
  strong {
    font-weight: var(--weight-body);
    font-variant-numeric: tabular-nums;
  }
  .info {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
    overflow-wrap: anywhere;
    hyphens: auto;
  }
  button.info {
    min-height: var(--hit-min);
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--color-ink);
    text-align: left;
    cursor: pointer;
  }
  .title {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1);
    font-weight: var(--weight-strong);
  }
  .link {
    color: var(--color-accent);
  }
  button.info:hover .link {
    text-decoration: underline;
    text-underline-offset: 4px;
  }
  .ok {
    display: inline-flex;
    color: var(--color-success);
  }
  .name {
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
  }
  .error {
    color: var(--color-danger);
    font-size: var(--text-caption);
  }
</style>
