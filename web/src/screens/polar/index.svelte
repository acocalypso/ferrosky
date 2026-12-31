<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap, type Schemas } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { occupied } from "$core/occupied.svelte";
  import { resource } from "$core/resource.svelte";
  import { session as daemon } from "$core/session.svelte";
  import { Button, Card, ErrorState, ProgressBar, Skeleton } from "$ui";
  import { actions, blocked } from "../guiding/act.svelte";
  import { loadAdjuster, motorsAligning, reasonText, type Adjuster as AdjusterDto } from "./adjuster";
  import Adjust from "./Adjust.svelte";
  import Adjuster from "./Adjuster.svelte";
  import AdjusterLine from "./AdjusterLine.svelte";
  import Frame from "./Frame.svelte";
  import Knobs from "./Knobs.svelte";
  import { EMPTY, staleness, stepsOf, type View } from "./model";
  import { load, reduce, remember } from "./session";
  import Setup from "./Setup.svelte";
  import { angle } from "./target";

  const view = resource<View>(load, { topics: ["polar.*"], reduce });
  const devices = resource((signal) => unwrap(api.GET("/devices", { signal })), {
    topics: ["device.connected", "device.disconnected"],
  });
  const adjuster = resource<AdjusterDto | null>(loadAdjuster, {
    topics: ["polar.adjuster", "profile.activated", "settings.changed"],
    reduce: (_, event) => (event.topic === "polar.adjuster" ? (event.data as unknown as AdjusterDto) : undefined),
  });
  const act = actions();
  const rig = occupied();

  let now = $state(Date.now());
  const v = $derived(view.data ?? EMPTY);
  const session = $derived(v.session);
  const active = $derived(session !== null && session.status !== "ended");
  const paused = $derived(session?.status === "paused");
  const adjusting = $derived(session?.step === "adjusting" || session?.step === "verifying");
  const online = $derived(daemon.phase === "online");
  const stale = $derived(staleness(v, now, online));
  const motors = $derived(motorsAligning(adjuster.data, session?.adjuster));
  const manualWait = $derived(!paused && session?.progress?.status === "waitingForManualRotation");

  const connected = (kind: string) =>
    Object.values(devices.data ?? {}).some(
      (d) => (d as Schemas["DeviceSummaryDto"]).kind === kind && (d as Schemas["DeviceSummaryDto"]).connected,
    );
  const reason = $derived(
    blocked() ?? (devices.data && !connected("camera") ? t("polar.needCamera") : undefined) ?? rig.reason,
  );
  const mountReason = $derived(devices.data && !connected("mount") ? t("polar.needMount") : undefined);

  // The age of a measurement counts on the screen; the screen stays on while aligning.
  $effect(() => {
    if (!active) return;
    const timer = setInterval(() => (now = Date.now()), 1000);
    let lock: WakeLockSentinel | undefined;
    let gone = false;
    const keepOn = () => {
      now = Date.now();
      if (document.visibilityState !== "visible") return;
      // Missing without TLS; then the screen dims as usual.
      navigator.wakeLock?.request("screen").then(
        (next) => {
          if (gone) void next.release();
          else lock = next;
        },
        () => {},
      );
    };
    keepOn();
    document.addEventListener("visibilitychange", keepOn);
    return () => {
      gone = true;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", keepOn);
      void lock?.release();
    };
  });
  // Set the clock when data arrives, so a new measurement never shows an old age.
  $effect(() => {
    void v;
    now = Date.now();
  });

  const path = () => ({ params: { path: { id: session?.id ?? "" } } });
  const start = (body: Schemas["PolarStartRequest"]) =>
    act.run("start", async () => {
      const next = await unwrap(api.POST("/polar-alignment/sessions", { body }));
      remember(next.id);
      await view.reload();
    });
  const command = (key: "pause" | "resume") =>
    act.run(key, async () => {
      await unwrap(api.POST(`/polar-alignment/sessions/{id}/${key}`, path()));
      await view.reload();
    });
  const stop = () =>
    act.run("stop", async () => {
      await unwrap(api.DELETE("/polar-alignment/sessions/{id}", path()));
      await view.reload();
    });
  const pick = (x: number, y: number) =>
    act.run("pick", () =>
      unwrap(api.POST("/polar-alignment/sessions/{id}/reference-star", { ...path(), body: { x, y } })),
    );
  const stopMotors = () =>
    act.run("motors", async () => {
      await unwrap(api.POST("/polar-alignment/adjuster/stop"));
      await adjuster.reload();
    });
  async function again(): Promise<void> {
    remember(null);
    await view.reload();
  }

  const steps = $derived(stepsOf(session));
  const stepIndex = $derived(session ? steps.indexOf(session.step === "verifying" ? "adjusting" : session.step) : -1);
  const manualText = $derived(
    t(session?.method === "pole" ? "polar.status.turnAtPole" : "polar.status.waitingForManualRotation"),
  );
  const detail = $derived.by(() => {
    if (paused) return t("polar.status.paused");
    const status = session?.progress?.status;
    if (!status || status === "adjusting" || status === "verifying") return "";
    const key = `polar.status.${status}`;
    const text = t(key);
    return text === key ? status : text;
  });
  const warnings = $derived.by(() => {
    const m = v.last?.m;
    if (!m) return [];
    return [
      m.initialErrorHuge ? "huge" : m.initialErrorLarge ? "large" : "",
      m.declinationSpreadLarge ? "spread" : "",
      m.nearEastWest ? "eastWest" : "",
      m.turnMismatchDeg != null ? "turnMismatch" : "",
    ].filter(Boolean);
  });
  const result = $derived(session?.ended);
  const final = $derived(result?.final);
</script>

{#snippet motorCard()}
  {#if adjuster.data}
    <Adjuster dto={adjuster.data} busy={rig.reason} onchanged={adjuster.reload} />
  {/if}
{/snippet}

{#snippet controls()}
  <div class="row">
    {#if paused}
      <Button variant="primary" icon="play" busy={act.busy("resume")} disabledReason={blocked()} onclick={() => command("resume")}>
        {t("guiding.resume")}
      </Button>
    {:else}
      <Button busy={act.busy("pause")} disabledReason={blocked()} onclick={() => command("pause")}>
        {t("guiding.pause")}
      </Button>
    {/if}
    <Button variant="danger" icon="stop" busy={act.busy("stop")} disabledReason={blocked()} onclick={stop}>
      {t("polar.stop")}
    </Button>
  </div>
{/snippet}

{#if !view.data}
  {#if view.error}
    <ErrorState
      title={t("guiding.loadFailed")}
      message={problemText(view.error)}
      retryLabel={t("guiding.retry")}
      onretry={() => void view.reload()}
    />
  {:else}
    <Skeleton label={t("guiding.loading")} lines={4} />
  {/if}
{:else if !session}
  <div class="idle">
    <Setup
      {reason}
      {mountReason}
      motors={Boolean(adjuster.data?.connected && adjuster.data.automatic)}
      busy={act.busy("start")}
      onstart={start}
    />
    {@render motorCard()}
  </div>
{:else if active}
  <div class="run">
    <ol class="steps" style:--steps={steps.length}>
      {#each steps as step, i (step)}
        <li aria-current={i === stepIndex ? "step" : undefined} class={{ done: i < stepIndex }}>
          {t(`polar.step.${step}`)}
        </li>
      {/each}
    </ol>
    {#if manualWait}
      <p class="prompt" role="alert">{manualText}</p>
    {:else if detail && !adjusting}
      <p class="detail" role="status">{detail}</p>
    {/if}
    {#if adjusting}
      <Adjust view={v} {stale} {now} {motors} />
      {#if session.adjuster}
        <AdjusterLine step={session.adjuster} busy={act.busy("motors")} reason={blocked()} onstop={stopMotors} />
      {/if}
    {:else}
      <ProgressBar
        label={t("polar.progress")}
        value={session.progress?.fraction ?? null}
      />
    {/if}
    {@render controls()}
    {#if warnings.length > 0}
      <ul class="warnings">
        {#each warnings as warning (warning)}<li>{t(`polar.warning.${warning}`)}</li>{/each}
      </ul>
    {/if}
    {#if adjusting && !motors}
      <details>
        <summary>{t("polar.knobs.title")}</summary>
        <Knobs view={v} {stale} />
      </details>
    {/if}
    {#if session.frame}
      <details>
        <summary>{t("polar.frame.title")}</summary>
        {#if adjusting}<p>{t("polar.frame.hint")}</p>{/if}
        <Frame frame={session.frame} onpick={adjusting && !blocked() ? pick : undefined} />
      </details>
    {/if}
  </div>
{:else}
  <div class="idle">
    <Card>
      <div class={["ending", { achieved: result?.achieved }]}>
        {#if result?.achieved}
          <svg viewBox="0 0 48 48" aria-hidden="true"><circle cx="24" cy="24" r="21" /><path d="M14 25l7 7 14-15" /></svg>
        {/if}
        <h2>{result?.achieved ? t("polar.result.good") : t(`polar.result.${result?.reason ?? "cancelled"}`)}</h2>
        {#if final?.totalErrorArcmin != null}
          <p class="last tabular">{angle(final.totalErrorArcmin)}</p>
        {/if}
        {#if result?.errorReason}
          <p class="error">{reasonText(result.errorReason, result.errorReasonArgs, result.error)}</p>
        {:else if result?.error}
          <p class="error" lang="en">{result.error}</p>
        {:else if final}
          <p>
            {t(result?.achieved ? "polar.result.achieved" : "polar.result.notAchieved")}
            {t("polar.adjust.tolerance", { value: angle(final.toleranceArcmin) })}.
          </p>
        {/if}
      </div>
      {#if final}
        <dl class="tabular">
          <div><dt>{t("polar.result.before")}</dt><dd>{angle(final.initialTotalErrorArcmin)}</dd></div>
          <div><dt>{t("polar.adjust.altitude")}</dt><dd>{angle(final.altitudeErrorArcmin)}</dd></div>
          <div><dt>{t("polar.adjust.azimuth")}</dt><dd>{angle(final.azimuthErrorArcmin)}</dd></div>
        </dl>
      {/if}
      <div class="row">
        <Button variant="primary" onclick={again}>{t("polar.again")}</Button>
      </div>
    </Card>
    {@render motorCard()}
  </div>
{/if}

<style>
  .idle {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
  }

  .run {
    /* Keeps hidden screen reader text inside the scrolling page instead of stretching the document. */
    position: relative;
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    /* Without a width the auto margins shrink it to its text, and the target moves with every digit. */
    width: 100%;
    max-width: 60rem;
    margin-inline: auto;
  }

  .steps {
    display: grid;
    grid-template-columns: repeat(var(--steps), minmax(0, 1fr));
    gap: var(--space-1);
    list-style: none;
    text-align: center;
    font-size: var(--text-caption);
  }

  .steps li {
    padding: var(--space-1) 0;
    border-bottom: var(--stroke-focus) solid var(--color-line-subtle);
    color: var(--color-ink-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .steps li.done {
    border-color: var(--color-line);
  }

  .steps li[aria-current] {
    border-color: var(--color-accent);
    color: var(--color-ink);
    font-weight: var(--weight-strong);
  }

  .prompt {
    font-size: var(--text-readout);
    font-weight: var(--weight-strong);
    text-align: center;
  }

  .detail {
    text-align: center;
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: var(--space-inline);
    margin-top: var(--space-stack);
  }

  .row :global(.fs-btn) {
    flex: 1 1 8rem;
    max-width: 20rem;
    min-height: 56px;
  }

  .ending {
    display: grid;
    justify-items: center;
    gap: var(--space-2);
    text-align: center;
  }

  .ending svg {
    width: 4rem;
    height: 4rem;
    fill: none;
    stroke: var(--color-success);
    stroke-width: 3;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .last {
    font-size: clamp(3rem, 15vw, 5.5rem);
    font-weight: var(--weight-strong);
    line-height: 1.1;
  }

  .achieved .last {
    color: var(--color-success);
  }

  dl {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--space-2);
    max-width: 30rem;
    margin: var(--space-stack) auto 0;
    text-align: center;
  }

  dt {
    color: var(--color-ink-muted);
  }

  dd {
    margin: 0;
    font-weight: var(--weight-strong);
  }

  /* A short phone keeps pause and stop on the first screen. */
  @media (max-width: 559px) and (max-height: 740px) {
    .run {
      gap: var(--space-2);
    }

    .run .row {
      margin-top: 0;
    }
  }

  .warnings {
    padding-left: var(--space-5);
  }

  .error,
  p {
    overflow-wrap: anywhere;
  }

  .error {
    color: var(--color-danger);
  }
</style>
