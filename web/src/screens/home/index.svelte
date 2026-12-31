<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Overview from existing data: equipment, sequence, last image, guiding and a next step. */
  import { api, image, unwrap, type Schemas } from "$core/api";
  import { quietLook } from "$core/appUpdate";
  import { IN_APP } from "$core/daemon";
  import { formatDateTime, formatNumber } from "$core/format";
  import { guiderState } from "$core/guider.svelte";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource, type Resource } from "$core/resource.svelte";
  import { isDefaultSite } from "$core/site";
  import { Button, ErrorState, Icon, Skeleton, Stat } from "$ui";
  import ResumeOffer from "../sequence/ResumeOffer.svelte";
  import { ICONS, type Area } from "../../shell/routes";

  const devices = resource((signal) => unwrap(api.GET("/devices", { signal })), {
    topics: ["device.connected", "device.disconnected", "device.faulted", "device.namesChanged"],
  });
  const sequence = resource((signal) => unwrap(api.GET("/sequencer/state", { signal })), {
    topics: ["sequence.state"],
  });
  const images = resource(
    (signal) => unwrap(api.GET("/images", { params: { query: { limit: 1 } }, signal })),
    { topics: ["image.captured", "image.saved", "image.deleted"] },
  );
  const site = resource((signal) => unwrap(api.GET("/site", { signal })), {
    topics: ["settings.changed", "profile.activated"],
  });
  const guider = guiderState();
  const update = resource((signal) => unwrap(api.GET("/system/update", { signal })), {
    topics: ["update.changed"],
  });

  // A quiet note about a new version, never during a run. Hidden until the next version comes.
  const SEEN = "ferrosky.updateSeen";
  let seen = $state(localStorage.getItem(SEEN));
  const news = $derived(
    sequence.data && sequence.data.status !== "running" && update.data?.available?.version !== seen
      ? update.data?.available?.version
      : undefined,
  );
  function later() {
    if (!news) return;
    localStorage.setItem(SEEN, news);
    seen = news;
  }

  // The phone app is a program of its own, with versions of its own.
  const APP_SEEN = "ferrosky.appUpdateSeen";
  let appNews = $state<string | null>(null);
  $effect(() => {
    if (!IN_APP) return;
    const controller = new AbortController();
    quietLook(controller.signal).then(
      (version) => (appNews = version === localStorage.getItem(APP_SEEN) ? null : version),
      // No internet at the telescope is nothing special.
      () => {},
    );
    return () => controller.abort();
  });
  function appLater() {
    if (appNews) localStorage.setItem(APP_SEEN, appNews);
    appNews = null;
  }

  const all = $derived(Object.values(devices.data ?? {}) as Schemas["DeviceSummaryDto"][]);
  const connected = $derived(all.filter((d) => d.connected));
  const faulted = $derived(all.filter((d) => d.faulted));
  const last = $derived(images.data?.items[0]);
  const lastId = $derived(last?.id);
  let unavailable = $state(false);
  let thumbnail = $state("");

  $effect(() => {
    const id = lastId;
    thumbnail = "";
    unavailable = false;
    if (!id) return;
    const controller = new AbortController();
    let url = "";
    const { signal } = controller;
    image(`/images/${id}/preview?width=800&stretch=auto`, signal)
      .catch((error: unknown) => {
        if (signal.aborted) throw error;
        return image(`/images/${id}/thumbnail`, signal);
      })
      .then(
        (blob) => {
          if (!signal.aborted) thumbnail = url = URL.createObjectURL(blob);
        },
        () => {
          if (!signal.aborted) unavailable = true;
        },
      );
    return () => {
      controller.abort();
      if (url) URL.revokeObjectURL(url);
    };
  });

  // First steps of a new installation; gone once all are done or the user hides them.
  const HIDDEN = "ferrosky.firstSteps";
  let hidden = $state(localStorage.getItem(HIDDEN) === "hidden");
  const steps = $derived(
    site.data && devices.data && images.data
      ? [
          { key: "site", href: "#/system/site", done: !isDefaultSite(site.data) },
          { key: "connect", href: "#/equipment", done: connected.some((d) => d.kind === "camera") },
          { key: "capture", href: "#/capture", done: images.data.items.length > 0 },
        ]
      : [],
  );
  const current = $derived(steps.find((step) => !step.done));
  const guide = $derived(!hidden && current !== undefined);
  function hide() {
    hidden = true;
    localStorage.setItem(HIDDEN, "hidden");
  }

  const next = $derived.by(() => {
    if (!devices.data || !sequence.data) return null;
    if (faulted.length > 0) return { key: "fault", href: "#/equipment" };
    if (sequence.data.status === "running") return { key: "watch", href: "#/sequence" };
    if (!connected.some((device) => device.kind === "camera")) return { key: "connect", href: "#/equipment" };
    return { key: "capture", href: "#/capture" };
  });
</script>

{#snippet pending(resource: Resource<unknown>)}
  {#if resource.error}
    <ErrorState
      title={t("shell.home.failed")}
      message={problemText(resource.error)}
      retryLabel={t("shell.retry")}
      onretry={() => void resource.reload()}
    />
  {:else}
    <Skeleton label={t("shell.loading")} lines={2} />
  {/if}
{/snippet}

{#snippet heading(area: Area, label: string)}
  <h2>
    <a href={`#/${area}`}>
      <Icon name={ICONS[area]} />
      {label}
      <svg aria-hidden="true" width="18" height="18" viewBox="0 0 18 18">
        <path d="m6 4 5 5-5 5" fill="none" stroke="currentColor" stroke-width="1.6" />
      </svg>
    </a>
  </h2>
{/snippet}

<ResumeOffer />

{#if guide}
  <section class="guide">
    <div class="guide-head">
      <div>
        <h2>{t("shell.home.steps.title")}</h2>
        <p class="state">{t("shell.home.steps.intro")}</p>
      </div>
      <Button variant="ghost" onclick={hide}>{t("shell.home.steps.hide")}</Button>
    </div>
    <ol>
      {#each steps as step, i (step.key)}
        <li class={[step.done && "done"]}>
          <span class="mark" aria-hidden="true">{#if step.done}<Icon name="check" size={18} />{:else}{i + 1}{/if}</span>
          <div class="step">
            <strong>{t(`shell.home.steps.${step.key}`)}</strong>
            {#if step.done}<span class="sr-only">{t("shell.home.steps.done")}</span>
            {:else}<span class="state">{t(`shell.home.steps.${step.key}Hint`)}</span>{/if}
          </div>
          {#if !step.done}
            <a class={["fs-btn", step === current && "fs-primary"]} href={step.href}>{t(`shell.home.steps.${step.key}Go`)}</a>
          {/if}
        </li>
      {/each}
    </ol>
  </section>
{/if}

{#snippet newVersion(text: string, hide: () => void)}
  <section class="guide">
    <div class="guide-head">
      <p>{text}</p>
      <div class="choices">
        <a class="fs-btn" href="#/system/update">{t("shell.home.update.show")}</a>
        <Button variant="ghost" onclick={hide}>{t("shell.home.update.later")}</Button>
      </div>
    </div>
  </section>
{/snippet}
{#if news}{@render newVersion(t("shell.home.update.text", { version: news }), later)}{/if}
{#if appNews && sequence.data?.status !== "running"}
  {@render newVersion(t("shell.home.update.app", { version: appNews }), appLater)}
{/if}

<div class="console">
  <section class="frame">
    {@render heading("capture", t("shell.home.lastImage"))}
    <div class="field">
      {#if last && thumbnail}
        <img class={{ rotated: last.viewRotated }} src={thumbnail} alt={t("shell.home.thumbnail")} />
      {:else if last && unavailable}
        <p>{t("shell.home.failed")}</p>
      {:else if last}
        <Skeleton label={t("shell.loading")} lines={2} />
      {:else if images.data}
        <svg class="reticle" aria-hidden="true" viewBox="0 0 280 150" fill="none" stroke="currentColor">
          <circle cx="140" cy="75" r="63" stroke-dasharray="1 5.598" stroke-width="6" />
          <circle cx="140" cy="75" r="48" />
          <path d="M0 75h107m66 0h107M140 0v42m0 66v42" />
        </svg>
        <span class="camera"><Icon name="camera" size={36} /></span>
        <p>{t("shell.home.noImage")}</p>
      {:else}{@render pending(images)}{/if}
    </div>
    {#if last}
      <div class="metadata">
        <strong>{last.targetName ?? last.fileName ?? ""}</strong>
        <span>{formatDateTime(last.capturedAt)} · {formatNumber(last.exposureS)} s {last.filter ?? ""}</span>
      </div>
    {/if}
    {#if next && !(guide && (next.key === "connect" || next.key === "capture"))}
      <div class="next">
        <a class="fs-btn fs-primary" href={next.href}>
          <Icon name={next.key === "capture" ? "camera" : next.key === "watch" ? "sequence" : "connect"} />
          {t(`shell.home.next.${next.key}`)}
        </a>
      </div>
    {/if}
  </section>
  <div class="telemetry">
    <section>
      {@render heading("equipment", t("shell.area.equipment"))}
      {#if devices.data}
        <div class="reading">
          <span>{t("shell.home.connected")}</span>
          <strong>{connected.length}</strong>
        </div>
        {#if faulted.length > 0}
          <Stat label={t("shell.home.faulted")} value={faulted.map((d) => d.displayName ?? d.name ?? d.kind).join(", ")} tone="danger" />
        {/if}
        {#if connected.length}
          <ul>
            {#each connected as device}
              <li>{device.displayName ?? device.name ?? device.kind}</li>
            {/each}
          </ul>
        {/if}
      {:else}{@render pending(devices)}{/if}
    </section>
    <section>
      {@render heading("sequence", t("shell.area.sequence"))}
      {#if sequence.data}
        <p class="state">{t(`shell.sequence.${sequence.data.status}`)}</p>
        {#if sequence.data.error}<p class="error">{sequence.data.error}</p>{/if}
      {:else}{@render pending(sequence)}{/if}
    </section>
    {#if !guider.data || guider.data.state !== "disconnected"}
    <section>
      {@render heading("guiding", t("shell.area.guiding"))}
      {#if guider.data}
        <p class="state">{t(`shell.guider.${guider.data.state}`)}</p>
        <div class="reading">
          <span>{t("shell.home.rms")}</span>
          <strong>{guider.data.rms ? `${formatNumber(guider.data.rms.totalArcsec, 2)}″` : t("shell.home.noData")}</strong>
        </div>
      {:else}{@render pending(guider)}{/if}
    </section>
    {/if}
  </div>
</div>

<style>
  .console, .telemetry {
    display: grid;
    gap: var(--space-section);
    align-content: start;
    grid-template-columns: minmax(0, 1fr);
    overflow-wrap: anywhere;
  }

  section {
    background: var(--color-surface);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-card);
    padding: var(--space-1) var(--space-4) var(--space-4);
  }

  .guide {
    padding-block: var(--space-4);
  }

  .guide-head {
    display: flex;
    justify-content: space-between;
    align-items: start;
    gap: var(--space-3);
  }

  .choices {
    display: flex;
    flex-wrap: wrap;
    justify-content: end;
    gap: var(--space-2);
  }

  .guide ol {
    display: grid;
    gap: var(--space-2);
    list-style: none;
  }

  .guide li {
    align-items: center;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  .guide li::before {
    content: none;
  }

  .mark {
    display: grid;
    place-content: center;
    flex: none;
    width: 2rem;
    height: 2rem;
    border: var(--stroke-line) solid var(--color-line);
    border-radius: 50%;
    font-weight: var(--weight-strong);
  }

  .done .mark {
    color: var(--color-success);
    border-color: currentColor;
  }

  .step {
    display: flex;
    flex: 1 1 14rem;
    flex-direction: column;
    min-width: 0;
  }

  .step .state {
    margin: 0;
  }

  .guide .fs-btn {
    text-decoration: none;
  }

  h2 a, .reading, .metadata {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  h2 a {
    flex-wrap: nowrap;
    min-height: var(--hit-min);
    color: var(--color-ink);
    font-size: var(--text-section);
    text-decoration: none;
  }

  h2 a:hover, h2 :global([data-icon]), .camera {
    color: var(--color-accent);
  }

  h2 svg {
    margin-left: auto;
    color: var(--color-ink-muted);
  }

  .frame {
    display: flex;
    flex-direction: column;
  }

  .field {
    position: relative;
    display: grid;
    justify-items: center;
    align-content: center;
    flex: 1;
    min-height: clamp(11rem, 34dvh, 24rem);
    background: var(--color-viewport);
    border-radius: var(--radius-control);
    color: var(--color-ink-muted);
  }

  .rotated {
    transform: rotate(180deg);
  }

  img {
    position: absolute;
    width: 100%;
    height: 100%;
    object-fit: contain;
    border-radius: inherit;
  }

  .reticle {
    width: 15rem;
    color: var(--color-line);
  }

  .camera {
    position: absolute;
    top: calc(50% - 0.7em);
    transform: translateY(-50%);
    display: flex;
  }

  .next, .metadata {
    margin-top: var(--space-3);
  }

  .next a {
    text-decoration: none;
    width: 100%;
  }

  .reading, .metadata, .state {
    color: var(--color-ink-muted);
    font-variant-numeric: tabular-nums;
  }

  .reading {
    padding-top: var(--space-2);
    border-top: var(--stroke-line) solid var(--color-line-subtle);
  }

  .state {
    margin-bottom: var(--space-2);
  }

  strong {
    color: var(--color-ink);
    font-weight: var(--weight-strong);
  }

  ul {
    list-style: none;
    margin-top: var(--space-2);
  }

  li {
    display: flex;
    gap: var(--space-2);
    padding-block: var(--space-1);
  }

  li::before {
    content: "";
    flex: none;
    margin-top: 0.48em;
    width: 0.45em;
    height: 0.45em;
    background: var(--color-success);
    border-radius: 50%;
  }

  .error {
    color: var(--color-danger);
  }

  @media (min-width: 800px) {
    .console {
      grid-template-columns: minmax(0, 1fr) clamp(17rem, 34%, 24rem);
    }

    .field {
      min-height: clamp(18rem, 56dvh, 48rem);
    }

    .next a {
      width: auto;
    }
  }
</style>
