<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, ApiProblem, unwrap, type Schemas } from "$core/api";
  import { formatDateTime, formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Card, ErrorState, NumberInput, ProgressBar, Select, Skeleton, Switch, confirm, type Tone } from "$ui";
  import { actions, blocked } from "./act.svelte";
  import Coach from "./Coach.svelte";
  import GuideGraph from "./GuideGraph.svelte";
  import StarView from "./StarView.svelte";
  import { alertTexts } from "./texts";

  type State = Schemas["GuiderStateDto"];

  let readAt = 0;
  const guider = resource<State>(
    (signal) => {
      readAt = Date.now();
      return unwrap(api.GET("/guider/state", { signal }));
    },
    {
      topics: ["guider.state", "guider.settle", "guider.step", "guider.starLost", "guider.alert"],
      reduce: (data, e) => {
        if (e.topic === "guider.state") return e.data as unknown as State;
        if (e.topic === "guider.settle") {
          const { phase, progress } = e.data as unknown as Schemas["GuiderSettleEvent"];
          return phase === "done" ? undefined : { ...data, settling: true, settle: progress ?? data.settle };
        }
        // A step brings the RMS; the star is read again, at most every 2 s.
        if (e.topic !== "guider.step" || Date.now() - readAt >= 2000) return undefined;
        return { ...data, rms: (e.data as unknown as Schemas["GuideStepDto"]).rms ?? data.rms };
      },
    },
  );
  const calibration = resource<Schemas["CalibrationDto"] | null>(
    async (signal) => {
      try {
        return await unwrap(api.GET("/guider/calibration", { signal }));
      } catch (error) {
        // Not connected, or a guider without calibration data. Anything else is shown.
        if (error instanceof ApiProblem && error.status >= 400 && error.status < 500) return null;
        throw error;
      }
    },
    {
      topics: ["guider.state", "job.finished"],
      reduce: (data, e) => {
        if (e.topic !== "guider.state") return undefined;
        const state = e.data as unknown as State;
        return state.connected === (data !== null) && state.calibrated === (data?.calibrated ?? state.calibrated)
          ? data
          : undefined;
      },
    },
  );

  const act = actions();
  let source = $state("");
  let pixels = $state<number | null>(null);
  let raOnly = $state(false);

  const g = $derived(guider.data);
  const kind = $derived(g?.state ?? "disconnected");
  const follower = $derived(g?.source === "peer");
  const reason = $derived(blocked() ?? (follower ? t("guiding.blocked.follower") : undefined));
  const active = $derived(["calibrating", "guiding", "lostLock", "reacquiring", "paused"].includes(kind));
  const lost = $derived(kind === "lostLock" || kind === "reacquiring");
  const settling = $derived(g?.settling === true);
  const native = $derived(g?.source === "internal" || g?.source === "simulator");
  const tone = $derived<Tone>(
    lost || kind === "failed" ? "danger" : settling || kind === "paused" ? "warning" : kind === "guiding" ? "success" : "neutral",
  );
  const alert = $derived(g?.lastAlert && g.lastAlert.severity !== "info" ? g.lastAlert : null);

  const connect = () =>
    act.job("connect", () =>
      unwrap(
        api.POST("/guider/connection", {
          body: source ? { source: source as Schemas["GuiderSourceDto"] } : {},
        }),
      ),
    );
  const start = (forceCalibration: boolean) =>
    act.job("start", () => unwrap(api.POST("/guider/start", { body: { forceCalibration } })));
  const stop = () => act.run("stop", () => unwrap(api.POST("/guider/stop")));
  const pause = () => act.run("pause", () => unwrap(api.POST("/guider/pause")));
  const resume = () => act.run("resume", () => unwrap(api.POST("/guider/resume")));
  const dither = () =>
    act.job("dither", () =>
      unwrap(api.POST("/guider/dither", { body: { ...(pixels === null ? {} : { pixels }), raOnly } })),
    );
  const loop = () => act.run("loop", () => unwrap(api.POST("/guider/loop")));
  const selectStar = () => act.run("star", () => unwrap(api.POST("/guider/star", { body: {} })));

  async function ask(key: string, run: () => Promise<unknown>): Promise<void> {
    const yes = await confirm({
      title: t(`guiding.${key}.title`),
      message: t(`guiding.${key}.message`),
      confirmLabel: t(`guiding.${key}.confirm`),
      cancelLabel: t("guiding.cancel"),
      closeLabel: t("guiding.close"),
      danger: true,
    });
    if (yes) await run();
  }

  const recalibrate = () => ask("recalibrate", () => start(true));
  const clear = () =>
    ask("clear", async () => {
      await act.run("clear", () => unwrap(api.DELETE("/guider/calibration")));
      await calibration.reload();
    });
  const disconnect = () => {
    const run = () => act.run("disconnect", () => unwrap(api.DELETE("/guider/connection")));
    return active ? ask("disconnect", run) : run();
  };

  const rows = $derived(
    (["ra", "dec", "total"] as const).map((axis) => ({
      axis,
      arcsec: g?.rms ? g.rms[`${axis}Arcsec`] : null,
      px: g?.rms ? g.rms[`${axis}Px`] : null,
    })),
  );
  const alertText = $derived(alert ? alertTexts(alert) : null);
</script>

{#if !g}
  {#if guider.error}
    <ErrorState
      title={t("guiding.loadFailed")}
      message={problemText(guider.error)}
      retryLabel={t("guiding.retry")}
      onretry={() => void guider.reload()}
    />
  {:else}
    <Skeleton label={t("guiding.loading")} lines={4} />
  {/if}
{:else}
  <div class="layout">
    <div class="control">
      <Card title={t("guiding.control")}>
        <div class="state" role="status">
          <Badge label={settling ? t("guiding.state.settling") : t(`guiding.state.${kind}`)} {tone} />
          {#if g.cameraName}<span class="camera">{g.cameraName}</span>{/if}
        </div>

        {#if lost}
          <p class="banner danger" role="alert">
            <strong>{t("guiding.lost")}</strong>
            {#if g.starLost}<span lang="en">{g.starLost.status}</span>{/if}
          </p>
        {/if}
        {#if settling}
          <div class="banner">
            <ProgressBar
              label={t("guiding.settling")}
              value={g.settle ? Math.min(g.settle.timeS, g.settle.settleTimeS) : null}
              max={g.settle?.settleTimeS ?? 1}
              valueText={g.settle
                ? t("guiding.distance", { px: formatNumber(g.settle.distancePx, 1) })
                : undefined}
            />
          </div>
        {/if}
        {#if g.lastError && !active && g.lastError !== g.lastAlert?.title}
          <p class="banner danger"><span>{t("guiding.failed")}</span> <small lang="en">{g.lastError}</small></p>
        {/if}
        {#if alertText}
          <div class="banner">
            <strong lang={alertText.title.english ? "en" : undefined}>{alertText.title.text}</strong>
            {#each [alertText.explanation, alertText.fix] as part}
              {#if part}<p lang={part.english ? "en" : undefined}>{part.text}</p>{/if}
            {/each}
          </div>
        {/if}

        {#if !g.connected}
          <div class="row">
            <Button
              variant="primary"
              icon="connect"
              busy={act.busy("connect") || kind === "connecting"}
              disabledReason={reason}
              onclick={connect}
            >
              {t("guiding.connect")}
            </Button>
          </div>
          <details>
            <summary>{t("guiding.source.title")}</summary>
            <Select
              label={t("guiding.source.label")}
              bind:value={source}
              placeholder={t("guiding.source.profile")}
              closeLabel={t("guiding.close")}
              emptyText={t("guiding.none")}
              options={["", "internal", "phd2", "direct", "mgen2", "mgen3", "peer", "simulator"].map((value) => ({
                value,
                label: t(`guiding.source.${value || "profile"}`),
              }))}
            />
          </details>
        {:else}
          <div class="row main">
            {#if active || kind === "looping" || kind === "selected"}
              <Button variant="danger" icon="stop" busy={act.busy("stop")} disabledReason={reason} onclick={stop}>
                {t("guiding.stop")}
              </Button>
            {/if}
            {#if kind === "paused"}
              <Button variant="primary" icon="play" busy={act.busy("resume")} disabledReason={reason} onclick={resume}>
                {t("guiding.resume")}
              </Button>
            {:else if active}
              <Button busy={act.busy("pause")} disabledReason={reason} onclick={pause}>{t("guiding.pause")}</Button>
              <Button
                busy={act.busy("dither")}
                disabledReason={reason ?? (kind === "guiding" ? undefined : t("guiding.blocked.notGuiding"))}
                onclick={dither}
              >
                {t("guiding.dither")}
              </Button>
            {:else}
              <Button variant="primary" icon="play" busy={act.busy("start")} disabledReason={reason} onclick={() => start(false)}>
                {t("guiding.start")}
              </Button>
            {/if}
          </div>
          <details>
            <summary>{t("guiding.more")}</summary>
            <div class="more">
              <NumberInput
                label={t("guiding.ditherPixels")}
                unit="px"
                bind:value={pixels}
                min={0.1}
                max={100}
                help={t("guiding.ditherHelp")}
                invalidText={t("guiding.invalid")}
              />
              <Switch label={t("guiding.raOnly")} bind:checked={raOnly} />
              <div class="row">
                <Button busy={act.busy("start")} disabledReason={reason} onclick={recalibrate}>
                  {t("guiding.recalibrate.action")}
                </Button>
                <Button
                  busy={act.busy("loop")}
                  disabledReason={reason ?? (active ? t("guiding.blocked.active") : undefined)}
                  onclick={loop}
                >
                  {t("guiding.loop")}
                </Button>
                <Button
                  busy={act.busy("star")}
                  disabledReason={reason ?? (active ? t("guiding.blocked.active") : undefined)}
                  onclick={selectStar}
                >
                  {t("guiding.selectStar")}
                </Button>
                <Button busy={act.busy("disconnect")} disabledReason={reason} onclick={disconnect}>
                  {t("guiding.disconnect")}
                </Button>
              </div>
            </div>
          </details>
        {/if}
      </Card>

      <Card title={t("guiding.rms")}>
        <table class="tabular">
          <thead>
            <tr><th scope="col"><span class="sr-only">{t("guiding.axis")}</span></th><th scope="col">″</th><th scope="col">px</th></tr>
          </thead>
          <tbody>
            {#each rows as row (row.axis)}
              <tr class={row.axis}>
                <th scope="row">{t(`guiding.${row.axis}`)}</th>
                <td>{formatNumber(row.arcsec, 2)}</td>
                <td>{formatNumber(row.px, 2)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </Card>
      {#if g.connected && g.source !== "direct"}<StarView guider={g} />{/if}
    </div>

    <div class="data">
      {#if g.source !== "direct"}<GuideGraph />{/if}
      {#if calibration.error && !calibration.loading}
        <Card title={t("guiding.calibration.title")}>
          <p class="banner danger" role="alert">{problemText(calibration.error)}</p>
          <div class="row">
            <Button onclick={() => void calibration.reload()}>{t("guiding.calibration.retry")}</Button>
          </div>
        </Card>
      {:else if calibration.data}
        <Card title={t("guiding.calibration.title")}>
          {#if calibration.data.calibrated}
            <p>{t("guiding.calibration.from", { time: formatDateTime(calibration.data.at) })}</p>
            {#if calibration.data.orthogonalityErrorDeg != null}
              <p>{t("guiding.calibration.orthogonality", { deg: formatNumber(calibration.data.orthogonalityErrorDeg, 1) })}</p>
            {/if}
          {:else}
            <p>{t("guiding.calibration.none")}</p>
          {/if}
          {#if calibration.data.lastIssue}<p lang="en">{calibration.data.lastIssue}</p>{/if}
          <div class="row">
            <Button
              busy={act.busy("clear")}
              disabledReason={reason ??
                (active ? t("guiding.blocked.active") : calibration.data.calibrated ? undefined : t("guiding.calibration.none"))}
              onclick={clear}
            >
              {t("guiding.clear.confirm")}
            </Button>
          </div>
        </Card>
      {/if}
      {#if g.connected && native}<Coach />{/if}
    </div>
  </div>
{/if}

<style>
  .layout {
    /* Keeps hidden screen reader text inside the scrolling page instead of stretching the document. */
    position: relative;
    display: grid;
    gap: var(--space-section);
    align-items: start;
  }

  .control,
  .data,
  .more {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    min-width: 0;
  }

  @media (min-width: 900px) {
    .layout {
      grid-template-columns: clamp(18rem, 34%, 26rem) minmax(0, 1fr);
    }
  }

  .state,
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
  }

  .main :global(.fs-btn) {
    flex: 1 1 6rem;
    min-height: 56px;
  }

  .row,
  .banner,
  details {
    margin-top: var(--space-stack);
  }

  .camera,
  p,
  .banner {
    overflow-wrap: anywhere;
  }

  .camera {
    color: var(--color-ink-muted);
    min-width: 0;
  }

  .banner {
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
  }

  .danger {
    padding: var(--space-2);
    border: var(--stroke-emphasis) solid var(--color-danger);
    color: var(--color-danger);
  }

  table {
    width: 100%;
    border-collapse: collapse;
    text-align: right;
  }

  th[scope="row"] {
    text-align: left;
  }

  th,
  td {
    padding: var(--space-1) 0 var(--space-1) var(--space-2);
  }

  td {
    font-size: var(--text-section);
  }

  .total {
    border-top: var(--stroke-line) solid var(--color-line-subtle);
  }

  .total th,
  .total td {
    font-weight: var(--weight-strong);
    font-size: var(--text-title);
  }
</style>
