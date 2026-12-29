<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The camera view: shutter, settings, the image and the list of images. */
  import { onMount } from "svelte";
  import { ApiProblem, api, unwrap, type Schemas } from "$core/api";
  import { formatDuration, formatNumber } from "$core/format";
  import { locale, problemText, t } from "$core/i18n.svelte";
  import { runJob, type JobRun } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import {
    Button,
    ErrorState,
    NumberInput,
    ProgressBar,
    Segmented,
    Select,
    Skeleton,
    Switch,
    TextInput,
  } from "$ui";
  import CameraCard from "../equipment/CameraCard.svelte";
  import Readout from "../equipment/Readout.svelte";
  import type { CameraState } from "../equipment/live.svelte";
  import ImagePanel from "./ImagePanel.svelte";
  import {
    FRAME_TYPES,
    MAX_COUNT,
    PRESETS_S,
    captureRequest,
    exposureRange,
    loadSettings,
    profileDefaults,
    remaining,
    storeSettings,
    type CameraCaps,
  } from "./logic";

  let { sequenceRunning }: { sequenceRunning: boolean } = $props();

  type Device = Schemas["DeviceStateDto_AnyJson_AnyJson"];
  type Job = Schemas["Job"];

  const DEVICE_TOPICS = ["device.connected", "device.disconnected", "device.faulted"];
  const camera = resource<Device>(
    (signal) =>
      unwrap(api.GET("/devices/{kind}", { params: { path: { kind: "camera" } }, signal })),
    {
      topics: [...DEVICE_TOPICS, "device.state"],
      reduce: (data, event) => {
        const changed = event.data as unknown as { kind: string; status?: Device["status"] };
        if (changed.kind !== "camera") return data;
        if (event.topic !== "device.state" || !changed.status) return undefined;
        return { ...data, status: changed.status };
      },
    },
  );
  const wheel = resource(
    (signal) =>
      unwrap(api.GET("/devices/filter-wheel/filters", { signal })).catch((e: unknown) => {
        // No wheel connected is not an error here.
        if (e instanceof ApiProblem && (e.status === 409 || e.status === 404)) return null;
        throw e;
      }),
    { topics: DEVICE_TOPICS },
  );
  const profile = resource((signal) => unwrap(api.GET("/profiles/active", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });

  /** A running job of one kind, whoever started it: it survives a reload. */
  const running = (kind: string) =>
    resource(
      (signal) =>
        unwrap(api.GET("/jobs", { params: { query: { state: "running", kind } }, signal })),
      {
        topics: ["job.created", "job.progress", "job.finished"],
        reduce: (data, event) => {
          const job = event.data as unknown as Job & { progress: Job["progress"] };
          const known = data.items.find((item) => item.id === job.id);
          if (event.topic === "job.progress") {
            if (!known) return data;
            return {
              ...data,
              items: data.items.map((i) => (i === known ? { ...i, progress: job.progress } : i)),
            };
          }
          return job.kind === kind ? undefined : data;
        },
      },
    );
  const thermalJobs = resource(
    async (signal) => (await unwrap(api.GET("/jobs", { params: { query: { state: "running" } }, signal }))).items,
    { topics: ["job.created", "job.finished"] },
  );
  const target = $derived((profile.data?.settings as { camera?: { coolingTargetC?: number } } | undefined)?.camera?.coolingTargetC ?? -10);
  const captures = running("camera.capture");
  const lives = running("camera.live-view");

  const connected = $derived(camera.data?.connected === true);
  const caps = $derived(
    connected ? (camera.data?.capabilities as unknown as CameraCaps | undefined) : undefined,
  );
  const status = $derived(camera.data?.status as unknown as Schemas["CameraStatusDto"] | undefined);
  const filters = $derived(wheel.data ?? []);
  const defaults = $derived(profileDefaults(profile.data?.settings));
  const settings = $state(loadSettings());
  $effect(() => storeSettings($state.snapshot(settings)));

  let own = $state.raw<JobRun | null>(null);
  /** Frames of the job started here; unknown for a job found running. */
  let ownCount = $state(1);
  let problem = $state.raw<unknown>(null);
  let stopping = $state(false);
  let livePending = $state(false);
  let liveMine: string | null = null;

  const foreign = $derived(captures.data?.items[0]);
  const capturing = $derived(own?.running === true || foreign !== undefined);
  const mine = $derived(own?.job && (!foreign || foreign.id === own.job.id) ? own : null);
  const progress = $derived(own?.running ? own.progress : foreign?.progress);
  const liveJob = $derived(lives.data?.items[0]);

  let now = $state(Date.now());
  $effect(() => {
    if (!capturing) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 500);
    return () => clearInterval(timer);
  });
  const left = $derived(remaining(status?.exposure, now));
  const phase = $derived.by(() => {
    const message = progress?.message;
    if (message === "downloading" || message === "saving") return t(`capture.phase.${message}`);
    if (message !== "exposing") return t("capture.phase.starting");
    return left === null
      ? t("capture.phase.exposing")
      : t("capture.phase.left", { time: formatDuration(Math.ceil(left)) });
  });
  const frame = $derived(
    mine && ownCount > 1 && ownCount < MAX_COUNT
      ? t("capture.frameOf", {
          n: Math.min(ownCount, Math.floor((progress?.fraction ?? 0) * ownCount) + 1),
          count: ownCount,
        })
      : "",
  );

  const access = $derived(
    session.phase === "offline"
      ? t("capture.why.offline")
      : !session.can("control")
        ? t("capture.why.scope")
        : undefined,
  );
  const blocked = $derived(
    access ??
      (!caps
        ? t("capture.why.camera")
        : sequenceRunning
          ? t("capture.why.sequence")
          : liveJob
            ? t("capture.why.live")
            : undefined),
  );
  const range = $derived(caps ? exposureRange(caps) : { min: 0, max: 86_400 });
  const separator = $derived(locale.current === "de" ? "," : ".");
  const effective = $derived({
    gain: settings.gain ?? defaults.gain ?? status?.gain ?? null,
    offset: settings.offset ?? defaults.offset ?? status?.offset ?? null,
    binning: settings.binning ?? defaults.binning ?? status?.binning ?? 1,
    readoutMode: settings.readoutMode ?? defaults.readoutMode ?? status?.readoutMode ?? 0,
  });
  const summary = $derived(
    [
      t(`capture.type.${settings.type}`),
      settings.filter,
      settings.loop ? t("capture.loop.short") : settings.count > 1 ? `${settings.count}×` : "",
      settings.save ? "" : t("capture.test"),
    ]
      .filter(Boolean)
      .join(", "),
  );

  function start() {
    if (!caps || capturing) return;
    problem = null;
    stopping = false;
    const body = captureRequest(
      $state.snapshot(settings),
      defaults,
      caps,
      filters.map((f) => f.name),
    );
    ownCount = body.count ?? 1;
    const run = runJob(() => unwrap(api.POST("/imaging/captures", { body })));
    own = run;
    run.done.catch((e: unknown) => {
      if (!(e instanceof ApiProblem && e.reason === "operation-cancelled")) problem = e;
    });
  }

  async function abort() {
    problem = null;
    stopping = true;
    try {
      if (own?.running) await own.cancel();
      else if (foreign) {
        await unwrap(api.DELETE("/jobs/{id}", { params: { path: { id: foreign.id } } }));
      }
    } catch (e) {
      problem = e;
      stopping = false;
    }
  }
  $effect(() => {
    if (!capturing) stopping = false;
  });

  async function startLive() {
    if (!caps) return;
    problem = null;
    livePending = true;
    const request = captureRequest($state.snapshot(settings), defaults, caps, []);
    try {
      const job = await unwrap(
        api.POST("/imaging/live-view", {
          body: { exposureS: request.exposureS, binning: request.binning ?? null },
        }),
      );
      liveMine = job.id;
      if (left_page || document.visibilityState === "hidden") await stopLive();
      else await lives.reload();
    } catch (e) {
      problem = e;
    } finally {
      livePending = false;
    }
  }

  async function stopLive(id = liveJob?.id ?? liveMine) {
    if (!id) return;
    if (id === liveMine) liveMine = null;
    try {
      // keepalive: the request must survive the page being closed.
      await unwrap(api.DELETE("/jobs/{id}", { params: { path: { id } }, keepalive: true }));
    } catch (e) {
      problem = e;
    }
  }

  let left_page = false;
  onMount(() => {
    const hidden = () => {
      if (document.visibilityState === "hidden" && liveMine) void stopLive(liveMine);
    };
    document.addEventListener("visibilitychange", hidden);
    return () => {
      document.removeEventListener("visibilitychange", hidden);
      left_page = true;
      if (liveMine) void stopLive(liveMine);
    };
  });
</script>

<div class="layout">
  <div class="main">
    <ImagePanel liveJobId={liveJob?.id ?? null} {access} colour={caps !== undefined && caps.sensorType !== "mono"} />
  </div>

  <div class="side">
    <section class="shot" aria-label={t("capture.shot")}>
      {#if camera.error && !camera.data}
        <ErrorState
          title={t("capture.cameraFailed")}
          message={problemText(camera.error)}
          retryLabel={t("capture.retry")}
          onretry={() => void camera.reload()}
        />
      {:else if !camera.data}
        <Skeleton label={t("capture.loading")} lines={2} />
      {:else if !connected}
        <p class="note">
          {t("capture.noCamera")} <a href="#/equipment">{t("capture.connectCamera")}</a>
        </p>
      {/if}
      {#if sequenceRunning}
        <p class="note" role="status">
          {t("capture.sequenceOwns")} <a href="#/sequence">{t("capture.toSequence")}</a>
        </p>
      {/if}

      <div class="trigger">
        <div class="exposure">
          <NumberInput
            label={t("capture.exposure")}
            unit="s"
            bind:value={() => settings.exposureS, (v) => (settings.exposureS = v ?? 1)}
            min={range.min}
            max={range.max}
            required
            decimalSeparator={separator}
            invalidText={t("capture.invalidNumber")}
            rangeText={t("capture.range", { min: formatNumber(range.min, 4), max: formatNumber(range.max) })}
          />
        </div>
        {#if capturing && !sequenceRunning}
          <Button variant="danger" busy={stopping} disabledReason={access} onclick={() => void abort()}>
            {t("capture.abort")}
          </Button>
        {:else}
          <Button variant="primary" icon="camera" busy={own?.running === true && !own.job} disabledReason={blocked} onclick={start}>
            {t("capture.start")}
          </Button>
        {/if}
      </div>
      <div class="presets" role="group" aria-label={t("capture.presets")}>
        {#each PRESETS_S.filter((s) => s >= range.min && s <= range.max) as seconds (seconds)}
          <button
            type="button"
            class="chip tabular"
            aria-pressed={settings.exposureS === seconds}
            onclick={() => (settings.exposureS = seconds)}
          >
            {formatNumber(seconds)} s
          </button>
        {/each}
      </div>

      {#if capturing}
        <ProgressBar
          label={frame ? `${phase} (${frame})` : phase}
          value={progress?.fraction ?? null}
        />
      {/if}
      {#if problem}<p class="problem" role="alert">{problemText(problem)}</p>{/if}
    </section>

    <section class="settings">
      {#if caps && caps.readoutModes.length > 1}
        <Readout modes={caps.readoutModes} value={effective.readoutMode} onchange={(v) => (settings.readoutMode = v)} />
      {/if}
      <details>
        <summary>
          <span>{t("capture.settings")}</span>
          <span class="current">{summary}</span>
        </summary>
        <div class="fields">
          <Select
            label={t("capture.frameType")}
            placeholder={t("capture.frameType")}
            closeLabel={t("capture.close")}
            emptyText={t("capture.frameType")}
            bind:value={() => String(settings.type), (v) => (settings.type = FRAME_TYPES.find((f) => f === v) ?? "light")}
            options={FRAME_TYPES.map((type) => ({ value: type, label: t(`capture.type.${type}`) }))}
          />
          {#if filters.length > 0}
            <Select
              label={t("capture.filter")}
              placeholder={t("capture.filter.current")}
              closeLabel={t("capture.close")}
              emptyText={t("capture.filter.current")}
              bind:value={() => (filters.some((f) => f.name === settings.filter) ? settings.filter : ""), (v) => (settings.filter = v)}
              options={[
                { value: "", label: t("capture.filter.current") },
                ...filters.map((f) => ({ value: f.name, label: f.name })),
              ]}
            />
          {/if}
          {#if caps?.gain.canSet}
            <NumberInput
              label={t("capture.gain")}
              bind:value={() => effective.gain, (v) => (settings.gain = v)}
              min={caps.gain.min}
              max={caps.gain.max}
              decimals={0}
              invalidText={t("capture.invalidNumber")}
              rangeText={t("capture.range", { min: caps.gain.min, max: caps.gain.max })}
            />
          {/if}
          {#if caps?.offset.canSet}
            <NumberInput
              label={t("capture.offset")}
              bind:value={() => effective.offset, (v) => (settings.offset = v)}
              min={caps.offset.min}
              max={caps.offset.max}
              decimals={0}
              invalidText={t("capture.invalidNumber")}
              rangeText={t("capture.range", { min: caps.offset.min, max: caps.offset.max })}
            />
          {/if}
          {#if caps && caps.binningModes.length > 1}
            <Segmented
              label={t("capture.binning")}
              bind:value={() => String(effective.binning), (v) => (settings.binning = Number(v))}
              options={caps.binningModes.map((b) => ({ value: String(b), label: `${b}×${b}` }))}
            />
          {/if}
          <Switch label={t("capture.loop")} help={t("capture.loop.help")} bind:checked={settings.loop} />
          {#if !settings.loop}
            <NumberInput
              label={t("capture.count")}
              bind:value={() => settings.count, (v) => (settings.count = v ?? 1)}
              min={1}
              max={MAX_COUNT}
              decimals={0}
              required
              invalidText={t("capture.invalidNumber")}
              rangeText={t("capture.range", { min: 1, max: MAX_COUNT })}
            />
          {/if}
          <Switch label={t("capture.save")} help={t("capture.save.help")} bind:checked={settings.save} />
          <TextInput label={t("capture.target")} bind:value={settings.targetName} />
        </div>
      </details>
      {#if camera.data && (caps?.canSetTemperature || caps?.hasDewHeater)}
        <CameraCard thermalOnly kind="camera" state={camera.data as unknown as CameraState} {target} jobs={thermalJobs.data ?? []} reload={() => void camera.reload()} />
      {/if}
      {#if caps}
        {#if liveJob}
          <Button block disabledReason={access} onclick={() => void stopLive()}>
            {t("capture.live.stop")}
          </Button>
        {:else}
          <Button block busy={livePending} disabledReason={blocked ?? (capturing ? t("capture.why.busy") : undefined)} onclick={() => void startLive()}>
            {t("capture.live.start")}
          </Button>
        {/if}
      {/if}
    </section>
  </div>
</div>

<style>
  .layout,
  .main,
  .side {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }

  /* One column on a phone: shutter first, then the image, then everything else. */
  .main,
  .side {
    display: contents;
  }

  .shot {
    order: -1;
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .settings {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .trigger {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: var(--space-3);
  }

  .exposure {
    flex: 1 1 9rem;
    min-width: 0;
  }

  /* In a narrow column the shutter gets its own, full line. */
  .trigger > :global(:last-child) {
    flex: 1 0 auto;
  }

  .presets {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1);
  }

  .chip {
    flex: 1 0 var(--hit-min);
    min-width: var(--hit-min);
    min-height: var(--hit-min);
    padding: 0;
    font-size: var(--text-caption);
    background: var(--color-raised);
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-control);
    cursor: pointer;
  }

  .chip[aria-pressed="true"] {
    background: var(--color-selection);
    color: var(--color-on-selection);
    border-color: var(--color-accent);
    border-width: var(--stroke-emphasis);
  }

  .current {
    font-weight: var(--weight-body);
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }

  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding-block: var(--space-2);
    min-width: 0;
  }

  .note,
  .problem {
    overflow-wrap: anywhere;
  }

  .problem {
    color: var(--color-danger);
  }

  @media (min-width: 40rem) and (orientation: landscape) {
    .layout {
      display: grid;
      grid-template-columns: minmax(0, 1fr) clamp(16rem, 37%, 24rem);
      align-items: start;
    }

    .main,
    .side {
      display: flex;
    }

    .side {
      background: var(--color-surface);
      border: var(--stroke-line) solid var(--color-line-subtle);
      border-radius: var(--radius-card);
      padding: var(--space-3);
    }

    .settings {
      border-top: var(--stroke-line) solid var(--color-line-subtle);
      padding-top: var(--space-1);
    }
  }
</style>
