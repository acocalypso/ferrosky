<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* What runs now, what comes next, how far the night is, and the run controls. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDuration } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Badge, Button, Card, confirm, EmptyState, ErrorState, Icon, ProgressBar, Skeleton } from "$ui";
  import type { Live } from "./live.svelte";
  import {
    ancestors,
    isExposure,
    nextStep,
    numberParam,
    progress,
    repetition,
    running,
    targetOf,
    textParam,
    type Item,
  } from "./model";
  import { kindName, summary } from "./names";

  interface Props {
    live: Live;
    onshow: (id: string) => void;
    onlibrary: () => void;
  }
  let { live, onshow, onlibrary }: Props = $props();

  const safety = resource((signal) => unwrap(api.GET("/devices/safety-monitor/state", { signal })), {
    topics: ["safety.changed", "device.connected", "device.disconnected", "device.faulted"],
  });
  const wheel = resource(
    (signal) => unwrap(api.GET("/devices/{kind}", { params: { path: { kind: "filter-wheel" } }, signal })),
    {
      topics: ["device.state", "device.connected", "device.disconnected"],
      reduce: (data, event) => (event.data.kind === "filter-wheel" ? undefined : data),
    },
  );

  const tree = $derived(live.definition.data?.tree);
  const run = $derived(live.state.data);
  const active = $derived(live.running && tree ? running(tree, live.nodes) : []);
  const now = $derived(active[0]);
  const state = $derived(now ? live.nodes.get(now.id) : undefined);
  const step = $derived(repetition(state?.detail));
  const next = $derived(now && tree ? nextStep(tree, live.nodes, now) : null);
  const total = $derived(tree ? progress(tree, live.nodes) : null);
  const failures = $derived(
    (tree?.order ?? [])
      .filter((item) => live.nodes.get(item.id)?.status === "failed" && item.parent)
      .map((item) => ({ item, error: live.nodes.get(item.id)?.error ?? "" })),
  );
  /* A failure is reported by the item and every container above it: show where it began. */
  const causes = $derived(
    failures.filter(
      (f) => !failures.some((other) => ancestors(other.item).some((up) => up.id === f.item.id)),
    ),
  );
  const jobs = $derived(live.running ? (live.jobs.data?.items ?? []) : []);
  const flipping = $derived(jobs.some((job) => job.kind === "mount.meridianFlip"));
  const capture = $derived(jobs.find((job) => job.kind === "camera.capture"));
  const exposure = $derived(now && isExposure(now.kind) ? numberParam(now.node, "exposureS") : null);
  const fraction = $derived(capture?.progress.fraction ?? null);
  const filter = $derived(
    now && isExposure(now.kind)
      ? (textParam(now.node, "filter") ?? ((wheel.data?.status as Schemas["FilterWheelStatusDto"] | null | undefined)?.filterName || null))
      : null,
  );
  const unsafe = $derived(safety.data?.connected === true && safety.data.status?.safe === false);
  const safetyWait = $derived(
    live.running &&
      (unsafe ||
        active.some(
          (item) =>
            item.kind === "safety.waitUntilSafe" ||
            /\bsafe\b/.test(live.nodes.get(item.id)?.detail ?? ""),
        )),
  );
  const target = $derived(now ? targetOf(now) : null);
  const empty = $derived(tree ? tree.order.every((item) => item.kind.startsWith("container.")) : false);
  const scope = $derived(session.can("control") ? undefined : t("sequence.needsControl"));
  const offline = $derived(session.phase !== "online" ? t("sequence.offline") : undefined);
  const blocked = $derived(scope ?? offline);

  const name = (item: Item) => kindName(item.kind, live.displayNames);
  const adviceName = (item: Item) => summary(item.node) || name(item);
  const reason = (id: string) => (live.issue?.id === id ? live.issue.reason : null);
  const issueItem = $derived(live.issue?.id ? tree?.byId.get(live.issue.id) : undefined);

  async function start(): Promise<void> {
    const yes = await confirm({
      title: t("sequence.start.title"),
      message: t("sequence.start.message"),
      confirmLabel: t("sequence.start"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
    });
    if (yes) await live.start();
  }

  async function skip(item: Item): Promise<void> {
    const yes = await confirm({
      title: t("sequence.skip.title"),
      message: t("sequence.skip.message", { name: name(item) }),
      confirmLabel: t("sequence.skip"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
    });
    if (yes) await live.skip(item.id);
  }
</script>

{#if !run || !tree}
  {#if live.state.error ?? live.definition.error}
    <ErrorState
      title={t("sequence.loadFailed")}
      message={problemText(live.state.error ?? live.definition.error)}
      retryLabel={t("sequence.retry")}
      onretry={() => {
        void live.state.reload();
        void live.definition.reload();
      }}
    />
  {:else}
    <Skeleton label={t("sequence.loading")} lines={4} />
  {/if}
{:else}
  <Card>
    {#if !empty || live.running || run.status !== "ready"}
    <div class="head">
      <h2 data-testid="status">
        {live.stopping ? t("sequence.status.stopping") : t(`sequence.status.${run.status}`)}
      </h2>
      {#if live.state.stale}<Badge tone="warning" label={t("sequence.stale")} />{/if}
    </div>

    <div class="controls">
      {#if live.running}
        <Button
          variant="danger"
          icon="stop"
          busy={live.pending === "stop" || live.stopping}
          disabledReason={blocked}
          onclick={() => void live.stop()}
        >
          {t("sequence.stop")}
        </Button>
        {#if now}
          <Button
            busy={live.pending === "skip" || live.skipping !== null}
            disabled={live.stopping}
            disabledReason={blocked}
            onclick={() => void skip(now)}
          >
            {t("sequence.skip")}
          </Button>
        {/if}
      {:else}
        <Button
          variant="primary"
          icon="play"
          busy={live.pending === "start"}
          disabledReason={blocked ?? (empty ? t("sequence.start.empty") : undefined)}
          onclick={() => void start()}
        >
          {t("sequence.start")}
        </Button>
      {/if}
    </div>
    {/if}
    {#if live.stopping}
      <p role="status">{t("sequence.stopping.detail")}</p>
    {:else if live.skipping}
      <p role="status">{t("sequence.skipping.detail")}</p>
    {/if}

    {#if live.issue}
      <div class="alert" role="alert">
        <Icon name="alert" />
        <div>
          <p class="strong">{t("sequence.issue.title")}</p>
          <p>{issueItem ? `${name(issueItem)}: ${live.issue.reason}` : live.issue.reason}</p>
          {#if issueItem}
            <Button onclick={() => issueItem && onshow(issueItem.id)}>{t("sequence.showItem")}</Button>
          {/if}
        </div>
      </div>
    {/if}
    {#if !live.running && !empty && live.advice.data?.length}
      <div class="alert advice" role="note">
        <Icon name="info" />
        <div>
          <p class="strong">{t("sequence.advice.title")}</p>
          <ul>
            {#each live.advice.data as item (`${item.node} ${item.kind}`)}
              {const about = $derived(tree.byId.get(item.node))}
              <li>
                {#if about && about.depth > 0}
                  <button class="link" type="button" onclick={() => onshow(item.node)}>{adviceName(about)}</button>
                {/if}
                <p>{t(`sequence.advice.${item.kind}`)}</p>
              </li>
            {/each}
          </ul>
        </div>
      </div>
    {/if}
    {#if flipping}
      <div class="alert" role="status"><Icon name="mount" /><p class="strong">{t("sequence.flip")}</p></div>
    {/if}
    {#if safetyWait}
      <div class="alert" role="status"><Icon name="safety" /><p class="strong">{t("sequence.safetyWait")}</p></div>
    {/if}
    {#if run.status !== "running" && run.error}
      <div class="alert" role="alert">
        <Icon name="alert" />
        <div>
          <p class="strong">{t("sequence.runError")}</p>
          <p>{run.error}</p>
        </div>
      </div>
    {/if}

    {#if live.running}
      {#if now}
        <div class="now">
          {#if target}<p class="target">{target}</p>{/if}
          {#if step}
            <p class="count tabular">{t("sequence.exposureOf", { n: step.index, m: step.total })}</p>
          {/if}
          {#if exposure !== null && fraction !== null}
            <ProgressBar
              label={t("sequence.exposureProgress")}
              value={fraction}
              valueText={t("sequence.left", { time: formatDuration((1 - fraction) * exposure) })}
            />
          {/if}
          <button class="link" type="button" onclick={() => onshow(now.id)}>
            <span class="label">{t("sequence.now")}</span>
            <span class="strong">{name(now)}</span>
          </button>
          {#if summary(now.node)}<p>{summary(now.node)}</p>{/if}
          {#if filter && !textParam(now.node, "filter")}<p>{t("sequence.filter", { filter })}</p>{/if}
          {#if state?.detail && !step}<p role="status">{state.detail}</p>{/if}
          {#each active.slice(1) as other (other.id)}
            <p>{t("sequence.also", { name: name(other) })}</p>
          {/each}
          <p class="label">
            {next ? t("sequence.next", { name: name(next), detail: summary(next.node) }) : t("sequence.next.none")}
          </p>
        </div>
      {:else}
        <p>{t("sequence.betweenSteps")}</p>
      {/if}
    {:else if empty}
      <EmptyState title={t("sequence.empty.title")} message={t("sequence.empty.message")} icon="sequence">
        {#snippet action()}
          <Button variant="primary" onclick={onlibrary}>{t("sequence.empty.open")}</Button>
        {/snippet}
      </EmptyState>
    {/if}

    {#if total && total.steps > 0 && run.status !== "ready"}
      <ProgressBar
        label={total.frames > 0 ? t("sequence.frames") : t("sequence.steps")}
        value={total.frames > 0 ? total.framesDone : total.stepsDone}
        max={total.frames > 0 ? total.frames : total.steps}
        valueText={t("sequence.of", {
          n: total.frames > 0 ? total.framesDone : total.stepsDone,
          m: total.frames > 0 ? total.frames : total.steps,
        })}
      />
    {/if}
    {#if total && total.frames > 0}
      <p>
        {#if total.remainingS === null}
          {t("sequence.remaining.open")}
        {:else}
          {t(run.status === "ready" ? "sequence.planned" : "sequence.remaining", {
            time: formatDuration(total.remainingS),
            count: total.frames - (run.status === "ready" ? 0 : total.framesDone),
          })}
        {/if}
      </p>
    {/if}
    {#if !live.complete}<p class="label">{t("sequence.historyIncomplete")}</p>{/if}
    {#if live.running}<p class="label">{t("sequence.noPause")}</p>{/if}
  </Card>

  {#if causes.length > 0}
    <Card title={t("sequence.errors")}>
      <ul class="errors">
        {#each causes.slice(-5).reverse() as cause (cause.item.id)}
          <li>
            <button class="link" type="button" onclick={() => onshow(cause.item.id)}>
              <span class="strong">{name(cause.item)}</span>
              <span>{reason(cause.item.id) ?? cause.error}</span>
            </button>
          </li>
        {/each}
      </ul>
    </Card>
  {/if}
{/if}

<style>
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
  }

  h2 {
    font-size: var(--text-title);
  }

  .controls {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  .controls :global(> *) {
    flex: 1 1 9rem;
  }

  .controls :global(.fs-btn) {
    width: 100%;
  }

  .alert {
    display: flex;
    gap: var(--space-2);
    align-items: flex-start;
    padding: var(--space-3);
    border: var(--stroke-focus) solid var(--color-danger);
    border-radius: var(--radius-card);
  }

  .advice {
    border: var(--stroke-line) solid var(--color-line);
  }

  .advice ul {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    list-style: none;
  }

  .alert div {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--space-2);
    min-width: 0;
  }

  .now {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }

  .target {
    font-size: var(--text-title);
    font-weight: var(--weight-strong);
    line-height: 1.2;
  }

  .count {
    font-size: var(--text-readout);
    font-weight: var(--weight-strong);
    line-height: 1.2;
  }

  .label {
    color: var(--color-ink-muted);
  }

  .strong {
    font-weight: var(--weight-strong);
  }

  p,
  .link {
    overflow-wrap: anywhere;
  }

  .link {
    display: flex;
    flex-direction: column;
    justify-content: center;
    align-items: flex-start;
    min-height: var(--hit-min);
    width: 100%;
    padding: 0;
    border: 0;
    background: none;
    color: var(--color-ink);
    font: inherit;
    text-align: start;
    text-decoration: underline;
    cursor: pointer;
  }

  .errors {
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }
</style>
