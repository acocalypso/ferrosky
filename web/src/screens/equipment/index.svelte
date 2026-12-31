<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The active profile, every slot at once, and a control card per connected device. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { problemText, reasonText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, ErrorState, ProgressBar, Skeleton, confirm } from "$ui";
  import PluginPanels from "../plugins/PluginPanels.svelte";
  import CameraCard from "./CameraCard.svelte";
  import DriverSetup from "./DriverSetup.svelte";
  import DomeCard from "./DomeCard.svelte";
  import FilterWheelCard from "./FilterWheelCard.svelte";
  import FlatCard from "./FlatCard.svelte";
  import FocuserCard from "./FocuserCard.svelte";
  import GuiderCard from "./GuiderCard.svelte";
  import { KINDS, type Kind } from "./kinds";
  import {
    blocked,
    deviceState,
    fail,
    type AnyState,
    type CameraState,
    type DomeState,
    type FilterWheelState,
    type FlatState,
    type FocuserState,
    type MountState,
    type RotatorState,
    type SafetyState,
    type SwitchState,
    type WeatherState,
  } from "./live.svelte";
  import MountCard from "./MountCard.svelte";
  import { pending } from "./connect";
  import Practice from "./Practice.svelte";
  import ProfileBar from "./ProfileBar.svelte";
  import { cancelConnect, connectEverything, rig } from "./rig.svelte";
  import RotatorCard from "./RotatorCard.svelte";
  import SafetyCard from "./SafetyCard.svelte";
  import Slot from "./Slot.svelte";
  import SwitchCard from "./SwitchCard.svelte";
  import { keyValue } from "./values";
  import WeatherCard from "./WeatherCard.svelte";

  const devices = resource((signal) => unwrap(api.GET("/devices", { signal })), {
    topics: ["device.connected", "device.disconnected", "device.faulted", "device.namesChanged", "profile.activated", "settings.changed"],
  });
  const names = resource((signal) => unwrap(api.GET("/devices/names", { signal })), { topics: ["device.namesChanged"] });
  const profile = resource((signal) => unwrap(api.GET("/profiles/active", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });
  const profiles = resource((signal) => unwrap(api.GET("/profiles", { signal })), {
    topics: ["profile.created", "profile.deleted", "profile.activated"],
  });
  const sequence = resource((signal) => unwrap(api.GET("/sequencer/state", { signal })), {
    topics: ["sequence.state"],
  });
  const jobs = resource(
    async (signal) => (await unwrap(api.GET("/jobs", { params: { query: { state: "running" } }, signal }))).items,
    {
      topics: ["job.created", "job.progress", "job.finished"],
      reduce: (items, event) => {
        if (event.topic !== "job.progress") return undefined;
        return items.map((j) => (j.id === event.data.id ? { ...j, progress: event.data.progress as Schemas["JobProgress"] } : j));
      },
    },
  );
  const guider = resource<Schemas["GuiderStateDto"]>(
    (signal) => unwrap(api.GET("/guider/state", { signal })),
    { topics: ["guider.state"], reduce: (_, e) => e.data as unknown as Schemas["GuiderStateDto"] },
  );
  const states = Object.fromEntries(KINDS.map((kind) => [kind, deviceState(kind)])) as Record<Kind, ReturnType<typeof deviceState>>;

  interface Settings {
    devices?: Partial<Record<Kind, { deviceId?: string | null }>>;
    camera?: { coolingTargetC?: number };
    guideCamera?: { coolingTargetC?: number };
  }
  const settings = $derived((profile.data?.settings ?? {}) as Settings);
  const summaries = $derived(devices.data as Record<Kind, Schemas["DeviceSummaryDto"]> | undefined);
  const running = $derived(jobs.data ?? []);

  const slots = $derived(
    KINDS.map((kind) => ({
      kind,
      deviceId: settings.devices?.[kind]?.deviceId,
      connected: kind === "guider" ? guider.data?.connected === true : summaries?.[kind]?.connected === true,
    })),
  );
  const connected = $derived(slots.filter((s) => s.connected));
  // Slots without a device wait behind a button, unless nothing is chosen yet.
  const inRig = $derived(slots.filter((s) => s.connected || s.deviceId || summaries?.[s.kind]?.faulted));
  const empty = $derived(slots.filter((s) => !inRig.includes(s)));
  let adding = $state(false);
  const showEmpty = $derived(adding || inRig.length === 0);
  const reason = $derived(blocked());
  const extra = $derived(reason ? { disabledReason: reason } : {});
  const sequenceRunning = $derived(sequence.data?.status === "running");
  const switchReason = $derived(
    reason ??
      (!session.can("admin")
        ? t("equipment.needAdmin")
        : sequenceRunning
          ? t("equipment.switchSequence")
          : connected.length > 0
            ? t("equipment.switchConnected")
            : undefined),
  );

  async function choose(kind: Kind, deviceId: string | null): Promise<boolean> {
    const id = profile.data?.id;
    if (!session.can("admin") || !id) return false;
    const patch: Record<string, unknown> = { devices: { [kind]: { deviceId } } };
    if (kind === "guider" && deviceId) patch.guiding = { source: deviceId.slice("guider:".length) };
    await unwrap(
      api.PATCH("/profiles/{id}/settings", {
        params: { path: { id } },
        body: patch as never,
        headers: { "Content-Type": "application/merge-patch+json" },
      }),
    );
    await profile.reload();
    return true;
  }

  async function disconnectAll() {
    if (
      (running.length > 0 || sequenceRunning) &&
      !(await confirm({
        title: t("equipment.disconnectAllQuestion"),
        message: t("equipment.disconnectAllDetail"),
        confirmLabel: t("equipment.disconnectAll"),
        cancelLabel: t("equipment.keepConnected"),
        closeLabel: t("equipment.close"),
        danger: true,
      }))
    )
      return;
    leaving = true;
    try {
      await unwrap(api.POST("/profiles/active/equipment/disconnect"));
      rig.errors = {};
      rig.batch = null;
    } catch (error) {
      fail(error);
    } finally {
      leaving = false;
    }
  }
  let leaving = $state(false);
  const disconnecting = $derived(leaving || running.some((j) => j.kind === "equipment.disconnectAll"));

  const show = (kind: Kind) => document.getElementById(`equipment-card-${kind}`)?.scrollIntoView({ block: "start" });
  function deviceError(kind: Kind): string | null {
    const state = states[kind].data;
    if (!state?.lastError) return null;
    return reasonText(state.lastErrorReason, state.lastErrorReasonArgs, state.lastError);
  }
  const reload = (kind: Kind) => () => void states[kind].reload();
  const toConnect = $derived(pending(slots).length);
  const loadError = $derived(devices.error ?? profile.error);
</script>

{#snippet content(kind: Kind, state: AnyState | undefined)}
        {#if kind === "guider"}
          {#if guider.data}<GuiderCard state={guider.data} />{/if}
        {:else if !state?.connected}
          {#if states[kind].error}
            <ErrorState title={t("equipment.loadFailed")} message={problemText(states[kind].error)} retryLabel={t("equipment.retry")} onretry={reload(kind)} />
          {:else}
            <Skeleton label={t("equipment.loading")} lines={3} />
          {/if}
        {:else if kind === "mount"}
          <MountCard state={state as unknown as MountState} jobs={running} guiding={guider.data?.state === "guiding"} reload={reload(kind)} />
        {:else if kind === "camera" || kind === "guideCamera"}
          <CameraCard {kind} state={state as unknown as CameraState} target={settings[kind]?.coolingTargetC ?? -10} jobs={running} reload={reload(kind)} />
        {:else if kind === "focuser"}
          <FocuserCard state={state as unknown as FocuserState} jobs={running} reload={reload(kind)} />
        {:else if kind === "filterWheel"}
          <FilterWheelCard state={state as unknown as FilterWheelState} jobs={running} reload={reload(kind)} />
        {:else if kind === "rotator"}
          <RotatorCard state={state as unknown as RotatorState} jobs={running} reload={reload(kind)} />
        {:else if kind === "dome"}
          <DomeCard state={state as unknown as DomeState} jobs={running} reload={reload(kind)} />
        {:else if kind === "flatDevice"}
          <FlatCard state={state as unknown as FlatState} jobs={running} reload={reload(kind)} />
        {:else if kind === "switch"}
          <SwitchCard state={state as unknown as SwitchState} reload={reload(kind)} />
        {:else if kind === "weather"}
          <WeatherCard state={state as unknown as WeatherState} />
        {:else}
          <SafetyCard state={state as unknown as SafetyState} />
        {/if}
{/snippet}

{#if summaries && profile.data}
  <div class="top">
    <div class="profile">
      <ProfileBar profiles={profiles.data?.items ?? []} active={profile.data.id} reason={switchReason} />
    </div>
    <div class="all">
      {#if toConnect > 0 || rig.batch?.running || connected.length === 0}
      <Button variant="primary" icon="connect" busy={rig.batch?.running === true} {...reason ? { disabledReason: reason } : toConnect === 0 && !rig.batch?.running ? { disabledReason: t("equipment.nothingToConnect") } : {}} onclick={() => void connectEverything(slots)}>{t("equipment.connectAll")}</Button>
      {/if}
      {#if connected.length > 0 || disconnecting}
      <Button icon="disconnect" busy={disconnecting} {...reason ? { disabledReason: reason } : {}} onclick={disconnectAll}>{t("equipment.disconnectAll")}</Button>
      {/if}
    </div>
  </div>

  {#if rig.batch}
    <div class="batch" role="status">
      {#if rig.batch.running}
        <ProgressBar label={rig.batch.current ? t("equipment.connectingNamed", { device: t(`equipment.kind.${rig.batch.current}`) }) : t("equipment.connecting")} value={rig.batch.connected} max={rig.batch.total} valueText={t("equipment.ofTotal", { n: rig.batch.connected, total: rig.batch.total })} />
        <Button icon="stop" {...extra} onclick={cancelConnect}>{t("equipment.cancelConnecting")}</Button>
      {:else}
        <p>{t("equipment.connectSummary", { n: rig.batch.connected, total: rig.batch.total })}</p>
      {/if}
    </div>
  {/if}

  <h2 class="sr-only">{t("equipment.devices")}</h2>
  <ul class="slots" id="equipment-slots">
    {#each showEmpty ? [...inRig, ...empty] : inRig as slot (slot.kind)}
      <Slot
        kind={slot.kind}
        connected={slot.connected}
        faulted={summaries[slot.kind].faulted}
        own={names.data?.names[slot.deviceId ?? ""] ?? null}
        name={slot.kind === "guider" ? null : (summaries[slot.kind].displayName ?? summaries[slot.kind].name)}
        chosen={slot.deviceId}
        value={slot.kind === "guider" ? (guider.data ? t(`equipment.guiderState.${guider.data.state}`) : "") : keyValue(slot.kind, states[slot.kind].data?.status)}
        lastError={slot.kind === "guider" ? (guider.data?.lastError ? t("guiding.failed") : null) : deviceError(slot.kind)}
        inUse={sequenceRunning || running.some((j) => j.resources.includes(slot.kind))}
        {reason}
        onchoose={(id) => choose(slot.kind, id)}
        onshow={() => show(slot.kind)}
      />
    {/each}
  </ul>
  {#if inRig.length > 0 && empty.length > 0}
    <div class="more">
      <Button variant="ghost" aria-expanded={adding} aria-controls="equipment-slots" onclick={() => (adding = !adding)}>
        {adding ? t("equipment.hideEmpty") : t("equipment.addDevice", { n: empty.length })}
      </Button>
    </div>
  {/if}

  <DriverSetup />
  <Practice connected={connected.length > 0} {sequenceRunning} />

  <div class="cards">
    {#each connected as slot (slot.kind)}
      <div id="equipment-card-{slot.kind}" class="card-slot">{@render content(slot.kind, states[slot.kind].data)}</div>
    {/each}
  </div>
{:else if loadError}
  <ErrorState title={t("equipment.loadFailed")} message={problemText(loadError)} retryLabel={t("equipment.retry")} onretry={() => { void devices.reload(); void profile.reload(); }} />
{:else}
  <Skeleton label={t("equipment.loading")} lines={6} />
{/if}

<PluginPanels placement="rigTab" />

<style>
  .top {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: var(--space-3);
    margin-bottom: var(--space-3);
  }
  .profile {
    flex: 1 1 13rem;
    min-width: 0;
    max-width: 24rem;
  }
  .all {
    display: flex;
    flex-wrap: wrap;
    flex: 1 1 15rem;
    gap: var(--space-2);
  }
  .all > :global(.fs-btn) {
    flex: 1 1 7rem;
    max-width: 16rem;
  }
  @media (max-width: 40rem) {
    .profile,
    .all > :global(.fs-btn) {
      max-width: none;
    }
  }
  .batch {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    margin-bottom: var(--space-3);
  }
  .more {
    margin-bottom: var(--space-section);
  }
  .slots {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 19rem), 1fr));
    gap: var(--space-2);
    margin: 0 0 var(--space-2);
    padding: 0;
    list-style: none;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 21rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }
  .card-slot {
    min-width: 0;
    scroll-margin-top: var(--space-3);
  }
</style>
