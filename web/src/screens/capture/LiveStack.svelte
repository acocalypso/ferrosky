<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { onDestroy } from "svelte";
  import { ApiProblem, api, image, unwrap, type Schemas } from "$core/api";
  import { formatBytes, formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { runJob } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import {
    Button,
    EmptyState,
    ErrorState,
    ImageView,
    NumberInput,
    Segmented,
    Select,
    Skeleton,
    Stat,
    TextInput,
    confirm,
    toast,
  } from "$ui";
  import { latest, previewWidth, rejections } from "./logic";

  type Session = Schemas["LivestackSession"];

  const sessions = resource((signal) => unwrap(api.GET("/livestack/sessions", { signal })), {
    topics: ["livestack.stack", "livestack.frame"],
  });
  let selected = $state("");
  const items = $derived(sessions.data?.items ?? []);
  const active = (s: Session) => s.state === "waiting" || s.state === "running";
  // The list starts with the newest session; the one that is collecting frames goes first.
  const current = $derived(items.find((s) => s.id === selected) ?? items.find(active) ?? items[0]);

  const dropped = $derived(sessions.data?.droppedFrames ?? 0);
  const reasons = $derived([
    ...rejections(current?.rejections),
    ...(dropped > 0 ? [["dropped", dropped] as const] : []),
  ]);

  const access = $derived(
    session.phase === "offline"
      ? t("capture.why.offline")
      : !session.can("control")
        ? t("capture.why.scope")
        : undefined,
  );
  const title = (s: Session) =>
    [s.target ?? t("capture.stack.allTargets"), s.filter ?? t("capture.stack.allFilters")].join(", ");

  // The stack image, again whenever the stack grew.
  let room = $state(0);
  let preview = $state.raw<Blob | null>(null);
  const loader = latest<Blob>(
    (blob) => (preview = blob),
    () => (preview = null),
  );
  const source = $derived(
    current?.width && current.frames > 0 && room > 0
      ? `/livestack/sessions/${current.id}/stack/preview?width=${previewWidth(room, window.devicePixelRatio, current.width)}`
      : "",
  );
  $effect(() => {
    const path = source;
    void [current?.frames, current?.updatedAt];
    if (!path) {
      loader.cancel();
      preview = null;
      return;
    }
    loader.run((signal) => image(path, signal));
  });
  onDestroy(() => {
    loader.cancel();
  });

  let pending = $state("");
  let problem = $state.raw<unknown>(null);
  async function act(name: string, run: () => Promise<unknown>) {
    pending = name;
    problem = null;
    try {
      await run();
      await sessions.reload();
    } catch (e) {
      problem = e;
    } finally {
      pending = "";
    }
  }

  let target = $state("");
  let filter = $state("");
  let binning = $state<number | null>(null);
  let combine = $state("mean");
  const create = () =>
    act("create", async () => {
      const made = await unwrap(
        api.POST("/livestack/sessions", {
          body: {
            target: target.trim() || null,
            filter: filter.trim() || null,
            binning,
            combine: combine === "kappaSigma" ? "kappaSigma" : "mean",
          },
        }),
      );
      selected = made.id;
    });

  const path = (s: Session) => ({ params: { path: { id: s.id } } });
  const stop = (s: Session) =>
    act("stop", () => unwrap(api.POST("/livestack/sessions/{id}/stop", path(s))));
  const restart = (s: Session) =>
    act("start", () => unwrap(api.POST("/livestack/sessions/{id}/start", path(s))));
  const save = (s: Session) =>
    act("save", async () => {
      const job = runJob(() =>
        unwrap(api.POST("/livestack/sessions/{id}/stack/save", { ...path(s), body: {} })),
      );
      await job.done;
      toast({ tone: "success", text: t("capture.stack.saved") });
    });
  async function remove(s: Session) {
    const yes = await confirm({
      title: t("capture.stack.delete.title"),
      message: t("capture.stack.delete.message", { name: title(s) }),
      confirmLabel: t("capture.delete"),
      cancelLabel: t("capture.cancel"),
      closeLabel: t("capture.close"),
      danger: true,
    });
    if (yes) await act("delete", () => unwrap(api.DELETE("/livestack/sessions/{id}", path(s))));
  }

  const missing = $derived(sessions.error instanceof ApiProblem && sessions.error.status === 404);
</script>

<h2 class="sr-only">{t("capture.view.stack")}</h2>
{#if missing}
  <EmptyState icon="alert" title={t("capture.stack.missing")} />
{:else if sessions.error && !sessions.data}
  <ErrorState
    title={t("capture.stack.failed")}
    message={problemText(sessions.error)}
    retryLabel={t("capture.retry")}
    onretry={() => void sessions.reload()}
  />
{:else if !sessions.data}
  <Skeleton label={t("capture.loading")} lines={3} />
{:else}
  {#if problem}<p class="problem" role="alert">{problemText(problem)}</p>{/if}
  <div class="layout">
    <div class="viewer" bind:clientWidth={room}>
      <ImageView
        label={t("capture.stack.image")}
        source={preview}
        labels={{ zoomIn: t("capture.zoomIn"), zoomOut: t("capture.zoomOut"), fit: t("capture.fit"), actualSize: "1:1" }}
        emptyText={current ? t("capture.stack.noStack") : t("capture.stack.none")}
        errorText={t("capture.badImage")}
      />
    </div>
    <div class="side">
      {#if current}
        {#if items.length > 1}
          <Select
            label={t("capture.stack.session")}
            placeholder={t("capture.stack.session")}
            closeLabel={t("capture.close")}
            emptyText={t("capture.stack.none")}
            bind:value={() => current.id, (v) => (selected = v)}
            options={items.map((s) => ({ value: s.id, label: title(s) }))}
          />
        {/if}
        <p class="name">{title(current)}: {t(`capture.stack.state.${current.state}`)}</p>
        {#if current.reason}<p class="problem">{problemText(new ApiProblem(0, { reason: current.reason }))}</p>{/if}
        <div class="stats">
          <Stat label={t("capture.stack.accepted")} value={formatNumber(current.frames)} />
          <Stat label={t("capture.stack.rejected")} value={formatNumber(current.rejectedFrames)} />
          <Stat label={t("capture.stack.memory")} value={formatBytes(current.memoryBytes)} />
        </div>
        {#if reasons.length > 0}
          <p>{t("capture.stack.reasons")}</p>
          <ul>
            {#each reasons as [reason, count] (reason)}
              <li>{t(`capture.stack.reason.${reason}`)}: {formatNumber(count)}</li>
            {/each}
          </ul>
        {/if}
        <div class="actions">
          <Button variant="primary" busy={pending === "save"} disabledReason={access ?? (current.frames === 0 ? t("capture.stack.noStack") : undefined)} onclick={() => void save(current)}>
            {t("capture.stack.save")}
          </Button>
          {#if active(current)}
            <Button busy={pending === "stop"} disabledReason={access} onclick={() => void stop(current)}>
              {t("capture.stack.stop")}
            </Button>
          {:else}
            <Button busy={pending === "start"} disabledReason={access} onclick={() => void restart(current)}>
              {t("capture.stack.restart")}
            </Button>
          {/if}
          <Button variant="ghost" busy={pending === "delete"} disabledReason={access} onclick={() => void remove(current)}>
            {t("capture.delete")}
          </Button>
        </div>
        {#if active(current)}<p class="hint">{t("capture.stack.stopHint")}</p>{/if}
      {/if}
      <details open={items.length === 0}>
        <summary>{t("capture.stack.new")}</summary>
        <div class="fields">
          <p class="hint">{t("capture.stack.explain")}</p>
          <TextInput label={t("capture.target")} placeholder={t("capture.stack.allTargets")} bind:value={target} />
          <TextInput label={t("capture.filter")} placeholder={t("capture.stack.allFilters")} bind:value={filter} />
          <NumberInput label={t("capture.binning")} placeholder={t("capture.stack.binningAuto")} bind:value={binning} min={1} max={4} decimals={0} invalidText={t("capture.invalidNumber")} rangeText={t("capture.range", { min: 1, max: 4 })} />
          <Segmented
            label={t("capture.stack.combine")}
            bind:value={combine}
            options={[
              { value: "mean", label: t("capture.stack.mean") },
              { value: "kappaSigma", label: "Kappa-Sigma" },
            ]}
          />
          <Button variant={current ? "secondary" : "primary"} busy={pending === "create"} disabledReason={access} onclick={() => void create()}>
            {t("capture.stack.start")}
          </Button>
        </div>
      </details>
    </div>
  </div>
{/if}

<style>
  .layout,
  .side,
  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }

  .viewer {
    height: clamp(16rem, 45dvh, 28rem);
    min-width: 0;
  }

  .name,
  li,
  .problem {
    overflow-wrap: anywhere;
  }

  .problem {
    color: var(--color-danger);
  }

  .hint {
    color: var(--color-ink-muted);
  }

  ul {
    list-style: none;
  }

  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(6.5rem, 1fr));
    gap: var(--space-2);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  @media (min-width: 40rem) and (orientation: landscape) {
    .layout {
      display: grid;
      grid-template-columns: minmax(0, 1fr) clamp(15rem, 34%, 22rem);
      align-items: start;
    }

    .side {
      background: var(--color-surface);
      border: var(--stroke-line) solid var(--color-line-subtle);
      border-radius: var(--radius-card);
      padding: var(--space-3);
    }

    .viewer {
      height: max(17rem, calc(100dvh - 14rem));
    }
  }
</style>
