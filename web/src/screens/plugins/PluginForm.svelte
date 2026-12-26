<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * The fields of an object schema. All fields with a value are sent, defaults included; an empty
   * field is left out.
   */
  import { tick } from "svelte";
  import { t } from "$core/i18n.svelte";
  import { formFields, setAt, valueAt, type FormField, type Schema } from "$core/panels";
  import type { ItemState } from "$core/plugins.svelte";
  import { Button, NumberInput, Select, Switch, TextInput } from "$ui";

  interface Props {
    schema: Schema;
    state: ItemState;
    submit: string;
    /** Why nothing can be changed or sent. */
    reason: string | undefined;
    onsubmit: (body: Record<string, unknown>) => void;
  }
  let { schema, state: kept, submit, reason, onsubmit }: Props = $props();

  const fields = $derived(formFields(schema));
  const disabled = $derived(reason !== undefined);
  let errors = $state<Record<string, string>>({});
  let texts = $state<Record<string, string>>({});
  let host: HTMLDivElement | undefined = $state();

  const id = (field: FormField) => JSON.stringify(field.path);
  const read = (field: FormField) => valueAt(kept.form, field.path);
  const problem = (field: FormField) => {
    const error = errors[id(field)];
    return error === undefined ? {} : { error };
  };
  const help = (field: FormField) => (field.help === undefined ? {} : { help: field.help });
  const bound = (field: FormField, key: string) =>
    typeof field.schema[key] === "number" ? (field.schema[key] as number) : undefined;

  function write(field: FormField, value: unknown) {
    delete errors[id(field)];
    kept.form = setAt(kept.form, field.path, value);
  }

  function number(field: FormField, value: number | null) {
    const low = bound(field, "exclusiveMinimum");
    const high = bound(field, "exclusiveMaximum");
    if (value !== null && field.kind === "integer" && !Number.isInteger(value)) {
      errors[id(field)] = t("plugins.wholeNumber");
    } else if (value !== null && low !== undefined && value <= low) {
      errors[id(field)] = t("plugins.above", { min: low });
    } else if (value !== null && high !== undefined && value >= high) {
      errors[id(field)] = t("plugins.below", { max: high });
    } else write(field, value ?? undefined);
  }

  function json(field: FormField, text: string) {
    texts[id(field)] = text;
    if (text.trim() === "") return write(field, undefined);
    try {
      write(field, JSON.parse(text) as unknown);
    } catch {
      errors[id(field)] = t("plugins.json");
    }
  }

  const range = (field: FormField) => {
    const min = bound(field, "minimum");
    const max = bound(field, "maximum");
    return {
      ...(min === undefined ? {} : { min }),
      ...(max === undefined ? {} : { max }),
      rangeText:
        max === undefined
          ? t("plugins.atLeast", { min: min ?? 0 })
          : min === undefined
            ? t("plugins.atMost", { max })
            : t("plugins.range", { min, max }),
    };
  };

  const shown = (value: unknown) => (typeof value === "string" ? value : JSON.stringify(value));
  const options = (field: FormField) =>
    (field.schema.enum as unknown[])
      .filter((value) => value !== null)
      .map((value) => ({ value: JSON.stringify(value), label: shown(value) }));

  async function send() {
    // A field that was just left commits its value first.
    await tick();
    if (host?.querySelector('[aria-invalid="true"]')) return;
    onsubmit($state.snapshot(kept.form));
  }
</script>

<div class="form" bind:this={host}>
  {#each fields as field (id(field))}
    {#if field.kind === "check"}
      <Switch label={field.title} {...help(field)} {disabled} checked={read(field) === true} onchange={(v) => write(field, v)} />
    {:else if field.kind === "choice"}
      <Select
        label={field.title}
        {...help(field)}
        {disabled}
        placeholder={field.title}
        closeLabel={t("plugins.cancel")}
        emptyText={t("plugins.noValues")}
        value={read(field) === undefined ? "" : JSON.stringify(read(field))}
        options={options(field)}
        onchange={(v) => write(field, JSON.parse(v) as unknown)}
      />
    {:else if field.kind === "integer" || field.kind === "number"}
      <NumberInput
        label={field.title}
        {...help(field)}
        {...problem(field)}
        {...range(field)}
        {disabled}
        invalidText={t("plugins.number")}
        value={typeof read(field) === "number" ? (read(field) as number) : null}
        onchange={(v) => number(field, v)}
      />
    {:else if field.kind === "text"}
      <TextInput
        label={field.title}
        {...help(field)}
        {disabled}
        {...typeof field.schema.maxLength === "number" ? { maxlength: field.schema.maxLength } : {}}
        value={typeof read(field) === "string" ? (read(field) as string) : ""}
        oninput={(v) => write(field, v === "" ? undefined : v)}
      />
    {:else}
      <TextInput
        label={field.title}
        {...help(field)}
        {...problem(field)}
        {disabled}
        value={texts[id(field)] ?? (read(field) === undefined ? "" : JSON.stringify(read(field)))}
        onchange={(v) => json(field, v)}
      />
    {/if}
  {/each}
  <div>
    <Button variant="primary" busy={kept.pending} disabledReason={reason} onclick={() => void send()}>{submit}</Button>
  </div>
</div>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }
</style>
