<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One item: its state and the few settings a phone may change. */
  import { untrack } from "svelte";
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDec, formatNumber, formatRa } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { navigate } from "$core/router.svelte";
  import { session } from "$core/session.svelte";
  import { Button, confirm, Dialog, NumberInput, Select, TextInput } from "$ui";
  import type { EditOutcome, Live } from "./live.svelte";
  import { isExposure, moveIndex, numberParam, parseDec, parseRa, repetition, textParam, type Item } from "./model";
  import { kindName, summary } from "./names";

  interface Props {
    live: Live;
    id: string;
    onclose: () => void;
  }
  let { live, id, onclose }: Props = $props();

  const item = $derived(live.definition.data?.tree.byId.get(id));
  const revision = $derived(live.definition.data?.revision ?? "");
  const status = $derived(live.nodes.get(id));
  const label = $derived(item ? kindName(item.kind, live.displayNames) : "");
  const exposure = $derived(item ? isExposure(item.kind) : false);
  const switching = $derived(item?.kind === "filterWheel.switchFilter" && textParam(item.node, "filter") !== null);
  const targeting = $derived(item?.kind === "container.deepSkyObject");
  const hasPosition = $derived(
    typeof (item?.node.params?.target as { raDeg?: unknown } | undefined)?.raDeg === "number",
  );
  const fixed = $derived(!item?.parent || /^container\.(start|target|end)Area$/.test(item.kind));

  const filters = resource((signal) => unwrap(api.GET("/devices/filter-wheel/filters", { signal })));

  /* The values and the revision the user is looking at. An edit is checked against them. */
  let seen = $state("");
  let exposureS = $state<number | null>(null);
  let count = $state<number | null>(null);
  let gain = $state<number | null>(null);
  let filter = $state("");
  let name = $state("");
  let ra = $state("");
  let dec = $state("");
  let found = $state<Schemas["CatalogObjectDto"][] | null>(null);
  let chosen = $state<string | null>(null);
  let note = $state("");
  let searching = $state(false);

  function read(from: Item): void {
    seen = revision;
    exposureS = numberParam(from.node, "exposureS");
    count = from.node.params?.count === undefined ? 1 : numberParam(from.node, "count");
    gain = numberParam(from.node, "gain");
    filter = textParam(from.node, "filter") ?? "";
    name = textParam(from.node, "name") ?? "";
    const at = from.node.params?.target as { raDeg?: number; decDeg?: number } | undefined;
    ra = at?.raDeg === undefined ? "" : formatRa(at.raDeg);
    dec = at?.decDeg === undefined ? "" : formatDec(at.decDeg);
    chosen = null;
    found = null;
  }

  $effect.pre(() => {
    id;
    untrack(() => {
      note = "";
      if (item) read(item);
    });
  });

  const outdated = $derived(seen !== revision);
  const expressions = $derived(
    ["exposureS", "count", "gain"].filter((key) => typeof item?.node.params?.[key] === "object" && item.node.params[key] !== null),
  );
  const blocked = $derived(
    !session.can("control")
      ? t("sequence.needsControl")
      : session.phase !== "online"
        ? t("sequence.offline")
        : undefined,
  );
  const options = $derived([
    ...(exposure ? [{ value: "", label: t("sequence.field.filterKeep") }] : []),
    ...(filters.data ?? []).map((f) => ({ value: f.name, label: f.name })),
  ]);

  function reread(): void {
    note = "";
    if (item) read(item);
  }

  function finish(outcome: EditOutcome): void {
    if (outcome === "conflict") {
      // What is shown now is the other client's version; the user decides again.
      note = t("sequence.conflict");
      if (item) read(item);
    } else if (outcome === "saved") {
      note = t("sequence.saved");
      if (item) read(item);
    }
  }

  /** Only what differs from the loaded values; `null` removes an optional setting. */
  function changes(from: Item): Record<string, unknown> {
    const params: Record<string, unknown> = {};
    const put = (key: string, value: unknown, was: unknown) => {
      if (value !== was && !expressions.includes(key)) params[key] = value;
    };
    if (exposure) {
      if (exposureS !== null) put("exposureS", exposureS, numberParam(from.node, "exposureS"));
      if (count !== null) put("count", count, from.node.params?.count ?? 1);
      put("gain", gain, numberParam(from.node, "gain"));
    }
    if (exposure || switching) put("filter", filter || null, textParam(from.node, "filter"));
    return params;
  }

  /** The longest exposure a step takes: a day. */
  const MAX_EXPOSURE_S = 86_400;
  const invalid = $derived(
    exposure &&
      ((exposureS !== null && !(exposureS > 0 && exposureS <= MAX_EXPOSURE_S)) ||
        (count !== null && !(Number.isInteger(count) && count >= 1 && count <= 10_000)) ||
        (gain !== null && !Number.isInteger(gain))),
  );

  async function save(): Promise<void> {
    if (!item) return;
    note = "";
    const params = changes(item);
    if (Object.keys(params).length === 0) return;
    finish(await live.patch(id, { params }, seen));
  }

  async function search(): Promise<void> {
    searching = true;
    note = "";
    try {
      found = await unwrap(api.GET("/catalog/search", { params: { query: { q: name.trim(), limit: 6 } } }));
    } catch {
      found = [];
    }
    searching = false;
  }

  async function saveTarget(): Promise<void> {
    note = "";
    const raDeg = parseRa(ra.replace(/[hms]/g, " "));
    const decDeg = parseDec(dec);
    if (!name.trim()) note = t("sequence.field.nameMissing");
    else if (chosen) finish(await live.setTarget({ nodeId: id, name: name.trim(), catalogObjectId: chosen }, seen));
    else if (raDeg === null || decDeg === null) note = t("sequence.field.coordinatesBad");
    else
      finish(
        await live.setTarget({ nodeId: id, name: name.trim(), target: { raDeg, decDeg, epoch: "j2000" } }, seen),
      );
  }

  const enable = async (enabled: boolean) => finish(await live.patch(id, { enabled }, revision));

  async function move(by: -1 | 1): Promise<void> {
    if (!item?.parent) return;
    const index = moveIndex(item, by);
    if (index !== null) finish(await live.move(id, item.parent.id, index, revision));
  }

  async function skip(): Promise<void> {
    const yes = await confirm({
      title: t("sequence.skip.title"),
      message: t("sequence.skip.message", { name: label }),
      confirmLabel: t("sequence.skip"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
    });
    if (yes) await live.skip(id);
  }

</script>

<Dialog open title={label || t("sequence.item")} closeLabel={t("sequence.close")} size="medium" {onclose}>
  <div class="body">
    {#if !item}
      <p role="status">{t("sequence.gone")}</p>
    {:else}
      {#if summary(item.node)}<p>{summary(item.node)}</p>{/if}
      {#if status}
        <p>{t("sequence.statusLine", { status: t(`sequence.node.${status.status}`) })}</p>
        {#if status.error}<p class="error">{status.error}</p>{/if}
        {#if status.detail}
          {const step = $derived(repetition(status.detail))}
          <p>{step ? t("sequence.exposureOf", { n: step.index, m: step.total }) : status.detail}</p>
        {/if}
      {/if}
      {#if live.issue?.id === id}<p class="error" role="alert">{live.issue.reason}</p>{/if}
      {#if live.running}<p class="muted">{t("sequence.editWhileRunning")}</p>{/if}
      {#if outdated}
        <div role="alert" class="alert">
          <p>{t("sequence.changedElsewhere")}</p>
          <Button onclick={reread}>{t("sequence.showCurrent")}</Button>
        </div>
      {/if}

      <div class="actions">
        {#if targeting}
          <Button
            icon="atlas"
            disabledReason={blocked ?? (hasPosition ? undefined : t("sequence.noCoordinates"))}
            onclick={() => navigate(`/atlas?seq=${encodeURIComponent(id)}`)}
          >
            {t("sequence.editInAtlas")}
          </Button>
        {/if}
        {#if live.running && status?.status === "running" && item.parent}
          <Button busy={live.pending === "skip"} disabledReason={blocked} onclick={() => void skip()}>
            {t("sequence.skip")}
          </Button>
        {/if}
        {#if !fixed}
          <Button
            busy={live.pending === "edit"}
            disabledReason={blocked}
            onclick={() => void enable(item.node.enabled === false)}
          >
            {t(item.node.enabled === false ? "sequence.enable" : "sequence.disable")}
          </Button>
        {/if}
        {#if !fixed && item.list === "items" && item.siblings > 1}
          <Button disabled={moveIndex(item, -1) === null} disabledReason={blocked} icon="chevron-up" onclick={() => void move(-1)}>
            {t("sequence.moveUp")}
          </Button>
          <Button disabled={moveIndex(item, 1) === null} disabledReason={blocked} icon="chevron-down" onclick={() => void move(1)}>
            {t("sequence.moveDown")}
          </Button>
        {/if}
      </div>

      {#if exposure || switching}
        <form
          onsubmit={(event) => {
            event.preventDefault();
            void save();
          }}
        >
          {#if exposure}
            {#if !expressions.includes("exposureS")}
              <NumberInput invalidText={t("sequence.field.number")} rangeText={t("sequence.field.exposureRange")} label={t("sequence.field.exposure")} unit="s" min={0.001} max={MAX_EXPOSURE_S} bind:value={exposureS} />
            {/if}
            {#if !expressions.includes("count")}
              <NumberInput invalidText={t("sequence.field.number")} rangeText={t("sequence.field.countRange")} label={t("sequence.field.count")} min={1} max={10_000} decimals={0} bind:value={count} />
            {/if}
            {#if !expressions.includes("gain")}
              <NumberInput invalidText={t("sequence.field.number")} label={t("sequence.field.gain")} help={t("sequence.field.gainHelp")} decimals={0} bind:value={gain} />
            {/if}
          {/if}
          {#if filters.data && filters.data.length > 0}
            <Select label={t("sequence.field.filter")} {options} bind:value={filter} placeholder={filter || t("sequence.field.filterKeep")} closeLabel={t("sequence.close")} emptyText={t("sequence.field.noFilters")} />
          {:else}
            <TextInput label={t("sequence.field.filter")} help={t("sequence.field.filterTyped")} bind:value={filter} />
          {/if}
          {#if expressions.length > 0}<p class="muted">{t("sequence.expressions")}</p>{/if}
          <Button type="submit" variant="primary" busy={live.pending === "edit"} disabledReason={blocked ?? (invalid || outdated ? t(outdated ? "sequence.changedElsewhere" : "sequence.field.number") : undefined)}>
            {t("sequence.save")}
          </Button>
        </form>
      {:else if targeting}
        <form
          onsubmit={(event) => {
            event.preventDefault();
            void saveTarget();
          }}
        >
          <TextInput label={t("sequence.field.target")} bind:value={name} maxlength={200} oninput={() => (chosen = null)} />
          <Button busy={searching} disabled={!name.trim()} icon="search" onclick={() => void search()}>
            {t("sequence.field.search")}
          </Button>
          {#if found}
            {#if found.length === 0}<p role="status">{t("sequence.field.nothingFound")}</p>{/if}
            {#each found as object (object.id)}
              <Button
                onclick={() => {
                  chosen = object.id;
                  name = object.name;
                  ra = object.coordinates ? formatRa(object.coordinates.raDeg) : "";
                  dec = object.coordinates ? formatDec(object.coordinates.decDeg) : "";
                  found = null;
                }}
              >
                {object.name}{object.magnitude == null ? "" : `, ${formatNumber(object.magnitude, 1)} mag`}
              </Button>
            {/each}
          {/if}
          <TextInput label={t("sequence.field.ra")} help={t("sequence.field.raHelp")} bind:value={ra} oninput={() => (chosen = null)} />
          <TextInput label={t("sequence.field.dec")} help={t("sequence.field.decHelp")} bind:value={dec} oninput={() => (chosen = null)} />
          <Button type="submit" variant="primary" busy={live.pending === "edit"} disabled={outdated} disabledReason={blocked}>
            {t("sequence.save")}
          </Button>
        </form>
      {/if}
      {#if note}<p role="status" class="note">{note}</p>{/if}
      <p class="muted">{t("sequence.desktopOnly")}</p>
    {/if}
  </div>
</Dialog>

<style>
  .body,
  form,
  .alert {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .alert {
    padding: var(--space-3);
    border: var(--stroke-emphasis) dashed var(--color-warning);
    border-radius: var(--radius-card);
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .error {
    color: var(--color-danger);
    font-weight: var(--weight-strong);
  }

  .note {
    font-weight: var(--weight-strong);
  }
</style>
