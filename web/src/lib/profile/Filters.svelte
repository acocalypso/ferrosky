<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script module lang="ts">
  export interface Filter {
    id: string;
    name: string;
    slot: number;
    focusOffsetSteps: number;
    autofocus?: { exposureS?: number | null } | null;
    [key: string]: unknown;
  }
</script>

<script lang="ts">
  /* The filters of the wheel: name, focus offset and autofocus exposure. */
  import { t } from "$core/i18n.svelte";
  import { Button, NumberInput, TextInput } from "$ui";

  interface Props {
    filters: Filter[];
    error?: string | undefined;
    disabled: boolean;
    onchange: (filters: Filter[]) => void;
  }
  let { filters, error, disabled, onchange }: Props = $props();
  const order = $derived([...filters].sort((a, b) => a.slot - b.slot));

  const change = (id: string, next: Partial<Filter>) =>
    onchange(filters.map((filter) => (filter.id === id ? { ...filter, ...next } : filter)));

  /** The filter whose name field is empty; the filter itself keeps its name. */
  let nameless = $state("");
  function rename(id: string, name: string) {
    nameless = name ? "" : id;
    if (name) change(id, { name });
  }

  // `crypto.randomUUID` needs HTTPS, which a daemon in the home network does not have.
  function uuid(): string {
    const bytes = crypto.getRandomValues(new Uint8Array(16));
    bytes[6] = ((bytes[6] as number) & 0x0f) | 0x40;
    bytes[8] = ((bytes[8] as number) & 0x3f) | 0x80;
    const hex = [...bytes].map((byte) => byte.toString(16).padStart(2, "0")).join("");
    return hex.replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, "$1-$2-$3-$4-$5");
  }

  function add() {
    let slot = 0;
    while (filters.some((filter) => filter.slot === slot)) slot += 1;
    onchange([...filters, { id: uuid(), name: t("profile.filter-new", { number: slot + 1 }), slot, focusOffsetSteps: 0 }]);
  }
</script>

{#each order as filter (filter.id)}
  <fieldset {disabled}>
    <legend>{t("profile.filter-slot")} {filter.slot + 1}</legend>
    <TextInput label={t("profile.filter-name")} value={filter.name} {disabled} maxlength={200} error={nameless === filter.id ? t("core.error.value-empty") : undefined} onchange={(name) => rename(filter.id, name.trim())} />
    <NumberInput
      label={t("profile.filter-offset")}
      value={filter.focusOffsetSteps}
      required
      invalidText={t("system.settings.number")}
      {disabled}
      onchange={(steps) => steps !== null && change(filter.id, { focusOffsetSteps: Math.round(steps) })}
    />
    <NumberInput
      label={t("profile.filter-autofocus")}
      value={filter.autofocus?.exposureS ?? null}
      min={0.001}
      placeholder={t("profile.default")}
      invalidText={t("system.settings.number")}
      rangeText={t("system.settings.range")}
      {disabled}
      onchange={(exposureS) => change(filter.id, { autofocus: { ...filter.autofocus, exposureS } })}
    />
    {#if !disabled}
      <Button
        variant="ghost"
        aria-label={t("profile.filter-remove-named", { name: filter.name })}
        onclick={() => onchange(filters.filter((other) => other.id !== filter.id))}
      >
        {t("profile.filter-remove")}
      </Button>
    {/if}
  </fieldset>
{/each}
{#if error}<p class="problem" role="alert">{error}</p>{/if}
{#if !disabled}<Button onclick={add}>{t("profile.filter-add")}</Button>{/if}

<style>
  fieldset {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 8rem), 1fr));
    gap: var(--space-2) var(--space-3);
    align-items: end;
    min-width: 0;
    margin: 0;
    padding: var(--space-3);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-card);
  }

  .problem {
    color: var(--color-danger);
  }
</style>
