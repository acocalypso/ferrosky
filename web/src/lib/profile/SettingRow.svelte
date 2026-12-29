<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { t } from "$core/i18n.svelte";
  import { Button, Field, NumberInput, Select, Switch, TextInput } from "$ui";
  import Filters, { type Filter } from "./Filters.svelte";
  import type { ProfileSettings } from "./profile.svelte";
  import { at, blocks, exampleName, parseHorizon, rows, type CameraCaps, type Choice, type HorizonPoint, type Row } from "./sheets";

  interface Props {
    pointer: string;
    profile: ProfileSettings;
    settings: unknown;
    camera?: CameraCaps | undefined;
    disabled: boolean;
  }
  let { pointer, profile, settings, camera, disabled }: Props = $props();

  const row = $derived(rows[pointer] as Row);
  const label = $derived(t(row.name));
  const unit = $derived(row.unitText ? t(row.unitText) : row.unit);
  const value = $derived(profile.value(pointer) ?? (row.nullable ? null : (row.default ?? null)));
  const error = $derived(profile.error(pointer));
  const range = $derived(camera && (row.need === "gain" || row.need === "offset") ? camera[row.need] : undefined);
  const min = $derived(range?.min ?? row.min);
  const max = $derived(range?.max ?? row.max);
  const help = $derived(
    range ? t("profile.camera-range", { min: String(range.min), max: String(range.max) }) : row.help ? t(row.help) : undefined,
  );

  const choices = $derived.by((): Choice[] => {
    const all = row.choices ?? [];
    if (row.need === "readoutModes") {
      return [...all, ...(camera?.readoutModes ?? []).map((name, index) => ({ value: index, label: readoutName(name) }))];
    }
    if (camera && pointer.endsWith("amera/binning")) {
      return camera.binningModes.map((n) => ({ value: n, label: `${n}x${n}` }));
    }
    return all;
  });
  const readoutName = (name: string) =>
    name
      .replace("Low conversion gain", t("equipment.lowGain"))
      .replace("High conversion gain", t("equipment.highGain"))
      .replace("Ultra mode", t("equipment.ultra"));
  const option = (choice: Choice) => ({
    value: JSON.stringify(choice.value),
    label: choice.name ? t(choice.name) : (choice.label ?? ""),
  });

  function number(next: number | null) {
    if (next === null && !row.nullable) return;
    if (next !== null && ((row.above !== undefined && next <= row.above) || (row.below !== undefined && next >= row.below))) {
      profile.refuse(pointer, t("system.settings.range"));
      return;
    }
    if (next === null && pointer === "/dome/radiusMm") {
      // Without a radius there is no geometry of the dome.
      profile.set("/dome", null);
      return;
    }
    profile.set(pointer, next !== null && row.editor === "integer" ? Math.round(next) : next);
  }
  const text = (next: string) => profile.set(pointer, next.trim() === "" && row.nullable ? null : next.trim());

  const lines = $derived(
    row.editor === "horizon"
      ? ((value as HorizonPoint[] | null) ?? []).map((p) => `${p.azimuthDeg} ${p.altitudeDeg}`).join("\n")
      : value === null
        ? ""
        : JSON.stringify(value, null, 2),
  );
  function block(typed: string) {
    if (typed === lines) return;
    if (row.editor === "horizon") {
      const points = parseHorizon(typed);
      if (typeof points === "number") profile.refuse(pointer, t("profile.horizon-line", { line: points }));
      else profile.set(pointer, points);
      return;
    }
    try {
      profile.set(pointer, typed.trim() === "" && row.nullable ? null : JSON.parse(typed));
    } catch (failure) {
      profile.refuse(pointer, t("core.json-invalid", { detail: failure instanceof Error ? failure.message : String(failure) }));
    }
  }

  function append(piece: string) {
    const template = typeof value === "string" ? value : "";
    const glue = template && !/[/_\- ]$/.test(template) && piece !== "/" ? "_" : "";
    profile.set(pointer, template + glue + piece);
  }

  interface Backlash {
    mode: string;
    [key: string]: unknown;
  }
  const backlash = $derived((value ?? { mode: "disabled" }) as Backlash);
  const METHODS: Record<string, Backlash> = {
    disabled: { mode: "disabled" },
    overshoot: { mode: "overshoot", steps: 100, approach: "inward" },
    offset: { mode: "offset", inwardSteps: 0, outwardSteps: 0 },
  };
  const STEPS: Record<string, [string, string][]> = {
    overshoot: [["steps", "profile.backlash-steps"]],
    offset: [
      ["inwardSteps", "profile.backlash-inward"],
      ["outwardSteps", "profile.backlash-outward"],
    ],
  };
</script>

{#snippet select(name: string, current: string, options: { value: string; label: string }[], onchange: (v: string) => void, note?: string)}
  <Select
    label={name}
    value={current}
    {options}
    placeholder={t("profile.none")}
    closeLabel={t("system.close")}
    emptyText=""
    help={note}
    {error}
    {disabled}
    {onchange}
  />
{/snippet}

{#if choices.length > 0}
  {@render select(label, JSON.stringify(value), choices.map(option), (next) => profile.set(pointer, JSON.parse(next)), help)}
{:else if row.editor === "boolean"}
  <div class="switch">
    <Switch {label} checked={value === true} {help} {error} {disabled} onchange={(next) => profile.set(pointer, next)} />
  </div>
{:else if row.editor === "integer" || row.editor === "number"}
  <NumberInput
    {label}
    {unit}
    value={typeof value === "number" ? value : null}
    {min}
    {max}
    required={!row.nullable}
    invalidText={t("system.settings.number")}
    rangeText={t("system.settings.range")}
    placeholder={row.nullable ? t("profile.default") : undefined}
    {help}
    {error}
    {disabled}
    onchange={number}
  />
{:else if row.editor === "secret"}
  {const stored = $derived((value as { set?: boolean } | null)?.set === true)}
  <div class="secret">
    <TextInput
      {label}
      type="password"
      value=""
      placeholder={stored ? t("profile.secret-stored") : undefined}
      {help}
      {error}
      {disabled}
      onchange={(next) => next && profile.set(pointer, next)}
    />
    {#if stored && !disabled}
      <Button variant="ghost" onclick={() => profile.set(pointer, null)}>{t("system.settings.clear")}</Button>
    {/if}
  </div>
{:else if row.editor === "filters"}
  <Filters filters={(value as Filter[] | null) ?? []} {error} {disabled} onchange={(next) => profile.set(pointer, next)} />
{:else if row.editor === "backlash"}
  {@render select(
    label,
    backlash.mode,
    [
      { value: "disabled", label: t("profile.backlash-off") },
      { value: "overshoot", label: t("profile.backlash-overshoot") },
      { value: "offset", label: t("profile.backlash-offset") },
    ],
    (mode) => profile.set(pointer, METHODS[mode]),
  )}
  {#each STEPS[backlash.mode] ?? [] as [key, name] (key)}
    <NumberInput
      label={t(name)}
      unit={t("profile.unit-steps")}
      value={backlash[key] as number}
      min={0}
      required
      invalidText={t("system.settings.number")}
      rangeText={t("system.settings.range")}
      {disabled}
      onchange={(next) => next !== null && profile.set(pointer, { ...backlash, [key]: Math.round(next) })}
    />
  {/each}
  {#if backlash.mode === "overshoot"}
    {@render select(
      t("profile.backlash-approach"),
      String(backlash.approach),
      [
        { value: "inward", label: t("profile.backlash-end-inward") },
        { value: "outward", label: t("profile.backlash-end-outward") },
      ],
      (approach) => profile.set(pointer, { ...backlash, approach }),
    )}
  {/if}
{:else if row.editor === "horizon" || row.editor === "json"}
  <Field {label} {help} {error}>
    {#snippet control({ id, describedby, invalid })}
      <textarea
        {id}
        class="fs-input"
        rows="5"
        spellcheck="false"
        value={lines}
        {disabled}
        aria-describedby={describedby}
        aria-invalid={invalid}
        onchange={(event) => block(event.currentTarget.value)}
      ></textarea>
    {/snippet}
  </Field>
{:else}
  <TextInput
    {label}
    {unit}
    value={typeof value === "string" ? value : ""}
    placeholder={row.editor === "directory" ? t("profile.default-folder") : undefined}
    {help}
    {error}
    {disabled}
    onchange={text}
  />
  {#if row.editor === "fileName"}
    <small class="example">
      {t("profile.name-example", { name: exampleName(String(value ?? ""), pointer, at(settings, "/imaging/fileFormat")) })}
    </small>
    {#if !disabled}
      <div class="blocks">
        {#each blocks as piece (piece.text)}
          <Button onclick={() => append(piece.text)}>{t(piece.name)}</Button>
        {/each}
      </div>
    {/if}
  {/if}
{/if}

<style>
  /* A switch sits beside its label; the field puts it below. */
  .switch > :global(.field) {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-items: center;
    column-gap: var(--space-3);
  }

  .switch :global(.error),
  .switch :global(.note) {
    grid-column: 1;
  }

  textarea {
    resize: vertical;
    font-family: var(--font-mono, monospace);
  }

  .example {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }

  .blocks {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .secret {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: var(--space-2);
  }

  .secret > :global(:first-child) {
    flex: 1 1 12rem;
  }
</style>
