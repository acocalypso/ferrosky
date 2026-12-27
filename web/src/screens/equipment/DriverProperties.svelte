<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* What only the driver of a device knows. Nothing appears when it has nothing to add. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, NumberInput, Select, Switch, TextInput } from "$ui";
  import { pathOf, type Kind } from "./kinds";
  import { blocked } from "./live.svelte";

  type Property = Omit<Schemas["DevicePropertyDto"], "value" | "choices"> & { value: unknown; choices?: unknown[] | null };

  let { kind }: { kind: Kind } = $props();
  const params = $derived({ path: { kind: pathOf(kind) } });
  const properties = resource(async (signal) => {
    const page = await unwrap(api.GET("/devices/{kind}/properties", { params, signal }));
    return page.items as unknown as Property[];
  });
  let busy = $state(false);
  let problem = $state("");
  const reason = $derived(blocked());
  const items = $derived(properties.data ?? []);
  const writable = $derived(items.filter((item) => item.writable));
  const fixed = $derived(items.filter((item) => !item.writable));

  async function change(item: Property, value: unknown) {
    busy = true;
    problem = "";
    try {
      await unwrap(api.PATCH("/devices/{kind}/properties", { params, body: { [item.name]: value } as never }));
    } catch (error) {
      problem = problemText(error);
    }
    await properties.reload();
    busy = false;
  }

  const text = (item: Property): string => {
    const { value } = item;
    const shown =
      value === null || value === undefined
        ? "-"
        : typeof value === "number"
          ? formatNumber(value, Number.isInteger(value) ? 0 : 3)
          : typeof value === "boolean"
            ? t(value ? "equipment.on" : "equipment.off")
            : typeof value === "string"
              ? value
              : JSON.stringify(value);
    return item.unit ? `${shown} ${item.unit}` : shown;
  };
</script>

{#if items.length > 0}
  <details>
    <summary>{t("profile.rig-driver-properties")}</summary>
    <div class="body">
      {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
      {#each writable as item (item.name)}
        {#if item.type === "boolean"}
          <Switch label={item.label} checked={item.value === true} {busy} disabledReason={reason} onchange={(on) => void change(item, on)} />
        {:else if item.choices?.length}
          <Select
            label={item.label}
            value={String(item.value)}
            options={item.choices.map((choice) => ({ value: String(choice), label: String(choice) }))}
            placeholder={t("equipment.noValue")}
            closeLabel={t("equipment.close")}
            emptyText={t("equipment.noValue")}
            disabled={busy}
            disabledReason={reason}
            onchange={(value) => void change(item, value)}
          />
        {:else if item.type === "number" || item.type === "integer"}
          {const range = $derived(
            item.min != null && item.max != null && item.min < item.max
              ? t("equipment.range", { min: item.min, max: item.max })
              : undefined,
          )}
          <NumberInput
            label={item.label}
            unit={item.unit ?? undefined}
            value={typeof item.value === "number" ? item.value : null}
            min={range ? (item.min ?? undefined) : undefined}
            max={range ? (item.max ?? undefined) : undefined}
            required
            invalidText={t("equipment.invalidNumber")}
            rangeText={range}
            help={range}
            disabled={busy}
            disabledReason={reason}
            onchange={(value) => value !== null && void change(item, item.type === "integer" ? Math.round(value) : value)}
          />
        {:else}
          <TextInput label={item.label} value={String(item.value ?? "")} disabled={busy} disabledReason={reason} onchange={(value) => void change(item, value)} />
        {/if}
      {/each}
      {#if fixed.length > 0}
        <dl>
          {#each fixed as item (item.name)}
            <dt>{item.label}</dt>
            <dd class="tabular">{text(item)}</dd>
          {/each}
        </dl>
      {/if}
      <div><Button variant="ghost" busy={properties.loading} onclick={() => void properties.reload()}>{t("profile.rig-properties-refresh")}</Button></div>
    </div>
  </details>
{/if}

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    padding: var(--space-2) 0;
  }

  dl {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    gap: var(--space-1) var(--space-3);
    margin: 0;
  }

  dt {
    color: var(--color-ink-muted);
  }

  dt,
  dd {
    overflow-wrap: anywhere;
  }

  .problem {
    color: var(--color-danger);
  }
</style>
