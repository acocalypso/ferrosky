<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDateTime, formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { occupied } from "$core/occupied.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Card, Dialog, EmptyState, ErrorState, NumberInput, ProgressBar, Skeleton } from "$ui";
  import { actions, blocked } from "../guiding/act.svelte";
  import Focuser from "./Focuser.svelte";
  import type { Report, Step } from "./run";
  import Thumb from "./Thumb.svelte";
  import VCurve from "./VCurve.svelte";
  import { load, reduce, type View } from "./view";

  type FocuserState = Schemas["DeviceStateDto_FocuserCapabilitiesDto_FocuserStatusDto"];

  let chosen = $state<string | null>(null);
  const view = resource<View>((signal) => load(chosen, signal), {
    topics: ["autofocus.point", "autofocus.fit", "job.progress", "job.finished"],
    reduce,
  });
  const focuser = resource<FocuserState>(
    async (signal) =>
      (await unwrap(
        api.GET("/devices/{kind}", { params: { path: { kind: "focuser" } }, signal }),
      )) as unknown as FocuserState,
    {
      topics: ["device.state", "device.connected", "device.disconnected", "device.faulted", "focuser.moved"],
      reduce: (data, event) => {
        if (event.topic === "focuser.moved") return undefined;
        if (event.data.kind !== "focuser") return data;
        if (event.topic !== "device.state" || event.data.connected !== data.connected) return undefined;
        return { ...data, status: event.data.status } as FocuserState;
      },
    },
  );
  const devices = resource((signal) => unwrap(api.GET("/devices", { signal })), {
    topics: ["device.connected", "device.disconnected"],
  });
  const history = resource(
    (signal) => unwrap(api.GET("/autofocus/reports", { params: { query: { limit: 10 } }, signal })),
    { topics: ["job.finished"], reduce: (data, e) => (e.data.kind === "autofocus.run" ? undefined : data) },
  );
  const profile = resource((signal) => unwrap(api.GET("/profiles/active", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });

  const act = actions();
  const rig = occupied();
  let exposure = $state<number | null>(null);
  let stepSize = $state<number | null>(null);
  let samples = $state<number | null>(null);
  let step = $state<Step | null>(null);
  let dialog = $state(false);

  const running = $derived(view.data?.job != null);
  const run = $derived(view.data?.run ?? null);
  const report = $derived(view.data?.report ?? null);
  const defaults = $derived(
    (profile.data?.settings as { autofocus?: Schemas["RunOptions"] } | undefined)?.autofocus,
  );
  const cameraMissing = $derived(
    devices.data != null &&
      !Object.values(devices.data).some((d) => {
        const device = d as Schemas["DeviceSummaryDto"];
        return device.kind === "camera" && device.connected;
      }),
  );
  // The curve needs a point in the middle.
  const evenSamples = $derived(samples !== null && samples % 2 === 0);
  const reason = $derived(
    blocked() ??
      (focuser.data && !focuser.data.connected ? t("focus.needFocuser") : undefined) ??
      (cameraMissing ? t("focus.needCamera") : undefined) ??
      rig.reason ??
      (evenSamples ? t("core.error.value-odd", { min: 5, max: 31 }) : undefined),
  );

  const start = () =>
    act.run("start", async () => {
      const changed = stepSize !== null || samples !== null;
      await unwrap(
        api.POST("/autofocus/runs", {
          body: {
            ...(exposure === null ? {} : { exposureS: exposure }),
            ...(changed && defaults
              ? {
                  options: {
                    ...defaults,
                    ...(stepSize === null ? {} : { stepSize }),
                    ...(samples === null ? {} : { samples }),
                  },
                }
              : {}),
          },
        }),
      );
      chosen = null;
      await view.reload();
    });
  const abort = () =>
    act.run("abort", () =>
      unwrap(api.DELETE("/jobs/{id}", { params: { path: { id: view.data?.job?.id ?? "" } } })),
    );
  function choose(id: string | null): void {
    chosen = id;
    void view.reload();
  }
  function open(next: Step): void {
    step = next;
    dialog = true;
  }

  const outcome = (r: Report) => r.outcome.status;
</script>

<div class="layout">
  <div class="main">
    <Card title={t("focus.autofocus.title")}>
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
      {:else}
        <div class="row">
          {#if running}
            <Button variant="danger" icon="stop" busy={act.busy("abort")} disabledReason={blocked()} onclick={abort}>
              {t("focus.autofocus.abort")}
            </Button>
          {:else}
            <Button variant="primary" icon="play" explain busy={act.busy("start")} disabledReason={reason} onclick={start}>
              {t("focus.autofocus.start")}
            </Button>
          {/if}
        </div>
        {#if view.data.job}
          <ProgressBar
            label={t("focus.autofocus.progress")}
            value={view.data.job.progress.fraction ?? null}
            valueText={t("focus.curve.points", { count: run?.points.length ?? 0 })}
          />
        {/if}
        {#if chosen}
          <div class="row"><Button onclick={() => choose(null)}>{t("focus.history.latest")}</Button></div>
        {/if}
        {#if report}
          <div class="outcome" role="status">
            <Badge
              label={t(`focus.outcome.${outcome(report)}`)}
              tone={outcome(report) === "succeeded" ? "success" : outcome(report) === "failed" ? "danger" : "warning"}
            />
            <span>{formatDateTime(report.finishedAt)}</span>
          </div>
          {#if report.outcome.status === "failed"}
            <p class="error" lang="en">{report.outcome.message}</p>
          {/if}
          {#if report.restorationError}
            <p class="error">{t("focus.result.restore", { error: report.restorationError })}</p>
          {/if}
        {/if}
        {#if run?.fit}
          <p class="fit tabular">
            {t("focus.result.fit", {
              position: String(Math.round(run.fit.position)),
              value: formatNumber(run.fit.value, 2),
              r2: formatNumber(run.fit.rSquared, 3),
            })}
          </p>
        {/if}
        {#if report}
          <p class="muted tabular">
            {t("focus.result.positions", {
              start: String(report.originalPosition),
              end: report.finalPosition == null ? "—" : String(report.finalPosition),
            })}
          </p>
        {/if}
        <VCurve {run} />
        {#if run && run.steps.length > 0}
          <ul class="steps">
            {#each run.steps as s (s.index)}
              <li>
                <button type="button" onclick={() => open(s)}>
                  <Thumb runId={run.id} step={s} />
                  <span class="tabular">{s.position}: {formatNumber(s.value, 2)}</span>
                </button>
              </li>
            {/each}
          </ul>
        {/if}
        {#if !running}
          <details>
            <summary>{t("focus.options.title")}</summary>
            <div class="fields">
              <NumberInput label={t("focus.options.exposure")} unit="s" bind:value={exposure} min={0.001} placeholder={t("focus.options.profile")} invalidText={t("focus.options.invalid")} />
              <NumberInput label={t("focus.options.stepSize")} bind:value={stepSize} min={1} decimals={0} placeholder={defaults ? String(defaults.stepSize) : ""} invalidText={t("focus.options.invalid")} />
              <NumberInput label={t("focus.options.samples")} bind:value={samples} min={5} max={31} decimals={0} error={evenSamples ? t("core.error.value-odd", { min: 5, max: 31 }) : undefined} placeholder={defaults ? String(defaults.samples) : ""} help={t("focus.options.odd")} invalidText={t("focus.options.invalid")} />
            </div>
          </details>
        {/if}
      {/if}
    </Card>
  </div>

  <div class="side">
    {#if focuser.data?.connected}
      <Focuser focuser={focuser.data} {running} />
    {:else if focuser.data}
      <EmptyState title={t("focus.needFocuser")} icon="focuser">
        {#snippet action()}<a class="fs-link-row" href="#/equipment">{t("focus.toEquipment")}</a>{/snippet}
      </EmptyState>
    {:else if focuser.error}
      <ErrorState
        title={t("guiding.loadFailed")}
        message={problemText(focuser.error)}
        retryLabel={t("guiding.retry")}
        onretry={() => void focuser.reload()}
      />
    {:else}
      <Skeleton label={t("guiding.loading")} lines={3} />
    {/if}

    {#if history.data && history.data.items.length > 0}
      <Card title={t("focus.history.title")}>
        <ul class="history">
          {#each history.data.items as item (item.id)}
            <li>
              <button type="button" aria-current={run?.id === item.id} onclick={() => choose(item.id)}>
                <span>{formatDateTime(item.finishedAt)}</span>
                <span>{t(`focus.outcome.${outcome(item)}`)}</span>
                <span class="tabular">{item.fit ? Math.round(item.fit.position) : "—"}</span>
              </button>
            </li>
          {/each}
        </ul>
      </Card>
    {/if}
  </div>
</div>

<Dialog bind:open={dialog} title={t("focus.steps.title", { number: (step?.index ?? 0) + 1 })} closeLabel={t("guiding.close")} size="large">
  {#if step && run}
    <Thumb runId={run.id} {step} stars />
    <p class="tabular">
      {t("focus.steps.detail", {
        position: String(step.position),
        value: formatNumber(step.value, 2),
        stars: step.starCount ?? 0,
        exposure: formatNumber(step.exposureS),
      })}
    </p>
  {/if}
</Dialog>

<style>
  .layout {
    /* Keeps hidden screen reader text inside the scrolling page instead of stretching the document. */
    position: relative;
    display: grid;
    gap: var(--space-section);
    align-items: start;
  }

  .main,
  .side {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    min-width: 0;
  }

  @media (min-width: 900px) {
    .layout {
      grid-template-columns: minmax(0, 1fr) minmax(18rem, 24rem);
    }
  }

  .row,
  .outcome {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
    margin-bottom: var(--space-stack);
  }

  .row :global(.fs-btn) {
    flex: 1 1 10rem;
    max-width: 24rem;
    min-height: 56px;
  }

  .fit {
    font-size: var(--text-section);
    font-weight: var(--weight-strong);
  }

  p {
    overflow-wrap: anywhere;
    margin-bottom: var(--space-1);
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .error {
    color: var(--color-danger);
  }

  .steps {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(6.5rem, 1fr));
    gap: var(--space-2);
    margin-top: var(--space-stack);
    list-style: none;
  }

  .history {
    list-style: none;
  }

  button {
    width: 100%;
    min-height: var(--hit-min);
    background: var(--color-raised);
    border: var(--stroke-line) solid var(--color-line-subtle);
    padding: var(--space-1);
    cursor: pointer;
    text-align: center;
    font-size: var(--text-caption);
  }

  .history button {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: var(--space-inline);
    padding: var(--space-2);
  }

  button[aria-current="true"] {
    border-color: var(--color-accent);
    border-width: var(--stroke-emphasis);
  }

  .fields {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 12rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }
</style>
