<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script module lang="ts">
  /* Unsaved edits live here, so that looking at another screen does not throw them away. */
  const draft = $state<{ profile: string; values: Record<string, unknown> }>({ profile: "", values: {} });
  window.addEventListener("beforeunload", (event) => {
    if (Object.keys(draft.values).length > 0) event.preventDefault();
  });
</script>

<script lang="ts">
  import { ApiProblem, api, unwrap } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, NumberInput, Select, Switch, TextInput } from "$ui";
  import { blocked, done, fail } from "./common";
  import Load from "./Load.svelte";
  import NinaImport from "./NinaImport.svelte";
  import { GROUPS, at, mergePatch, type Field } from "./logic";

  interface Loaded {
    id: string;
    name: string;
    etag: string;
    settings: unknown;
  }

  const loaded = resource<Loaded>(
    async (signal) => {
      const profile = await unwrap(api.GET("/profiles/active", { signal }));
      const answer = await api.GET("/profiles/{id}/settings", { params: { path: { id: profile.id } }, signal });
      const settings = await unwrap(Promise.resolve(answer));
      // Edits of another profile must not be written into this one.
      if (draft.profile !== profile.id) {
        draft.profile = profile.id;
        draft.values = {};
      }
      return { id: profile.id, name: profile.name, etag: answer.response.headers.get("etag") ?? "", settings };
    },
    { topics: ["settings.changed", "profile.activated"] },
  );

  let saving = $state(false);
  let errors = $state<Record<string, string>>({});
  let problem = $state("");
  const changes = $derived(Object.keys(draft.values).length);
  const readOnly = $derived(!session.can("admin"));

  const value = (data: Loaded, field: Field): unknown =>
    field.pointer in draft.values ? draft.values[field.pointer] : at(data.settings, field.pointer);

  function edit(data: Loaded, field: Field, next: unknown) {
    const empty = field.type === "optionalText" && next === "";
    const wanted = empty ? null : next;
    // A required number cannot be cleared.
    if (wanted === null && (field.type === "number" || field.type === "integer")) return;
    if (wanted === (at(data.settings, field.pointer) ?? null)) delete draft.values[field.pointer];
    else draft.values[field.pointer] = wanted;
    delete errors[field.pointer];
  }

  function discard() {
    draft.values = {};
    errors = {};
    problem = "";
  }

  async function save(data: Loaded) {
    saving = true;
    errors = {};
    problem = "";
    const sent = { ...draft.values };
    try {
      const answer = await api.PATCH("/profiles/{id}/settings", {
        params: { path: { id: data.id } },
        headers: { "Content-Type": "application/merge-patch+json", "If-Match": data.etag },
        body: mergePatch(sent),
      });
      if (!answer.response.ok) {
        const failed = ApiProblem.from(answer.response.status, answer.error);
        const listed = (answer.error as { errors?: { pointer: string; message: string }[] } | undefined)?.errors ?? [];
        const rest: string[] = [];
        for (const error of listed) {
          if (GROUPS.some((g) => g.fields.some((f) => f.pointer === error.pointer))) errors[error.pointer] = error.message;
          else rest.push(`${error.pointer}: ${error.message}`);
        }
        if (failed.status === 412) {
          await loaded.reload();
          problem = t("system.settings.conflict");
        } else if (listed.length) problem = [t("system.settings.invalid"), ...rest].join(" ");
        else fail(failed);
        return;
      }
      for (const [pointer, sentValue] of Object.entries(sent)) {
        if (draft.values[pointer] === sentValue) delete draft.values[pointer];
      }
      await loaded.reload();
      done(t("system.settings.saved"));
    } catch (error) {
      fail(error);
    } finally {
      saving = false;
    }
  }
</script>

{#snippet control(data: Loaded, field: Field)}
  {const current = $derived(value(data, field))}
  {const label = $derived(t(`system.field.${field.key}`))}
  {#if field.type === "bool"}
    <Switch {label} checked={current === true} error={errors[field.pointer]} disabled={readOnly} onchange={(next) => edit(data, field, next)} />
  {:else if field.type === "format" || field.type === "choice"}
    <Select
      {label}
      value={String(current)}
      options={field.choices?.map((c) => ({ value: c, label: t(`system.field.${field.key}.${c}`) })) ?? [{ value: "fits", label: "FITS" }, { value: "xisf", label: "XISF" }]}
      placeholder={label}
      closeLabel={t("system.close")}
      emptyText=""
      help={field.help ? t(`system.field.${field.key}.help`) : undefined}
      error={errors[field.pointer]}
      disabled={readOnly}
      onchange={(next) => edit(data, field, next)}
    />
  {:else if field.type === "text" || field.type === "optionalText"}
    <TextInput
      {label}
      value={typeof current === "string" ? current : ""}
      error={errors[field.pointer]}
      help={field.pointer === "/imaging/directory" ? t("system.settings.directoryHelp") : undefined}
      disabled={readOnly}
      onchange={(next) => edit(data, field, next)}
    />
  {:else}
    <NumberInput
      {label}
      value={typeof current === "number" ? current : null}
      min={field.min}
      max={field.max}
      invalidText={t("system.settings.number")}
      rangeText={t("system.settings.range")}
      placeholder={field.type === "optionalNumber" ? t("system.settings.automatic") : undefined}
      error={errors[field.pointer]}
      disabled={readOnly}
      onchange={(next) => edit(data, field, field.type === "integer" && next !== null ? Math.round(next) : next)}
    />
  {/if}
{/snippet}

<Load res={loaded}>
  {#snippet children(data)}
    <p class="muted">{t("system.settings.intro", { profile: data.name })}</p>
    {#if readOnly}<p class="note">{t("system.settings.readOnly")}</p>{/if}
    {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
    <div class="grid">
      {#each GROUPS as group (group.id)}
        <Card title={t(`system.group.${group.id}`)} level={3}>
          {#each group.fields.filter((f) => !f.advanced) as field (field.pointer)}{@render control(data, field)}{/each}
          {#if group.fields.some((f) => f.advanced)}
            <details open={group.fields.some((f) => f.advanced && (errors[f.pointer] || f.pointer in draft.values))}>
              <summary>{t("system.settings.advanced")}</summary>
              <div class="advanced">
                {#each group.fields.filter((f) => f.advanced) as field (field.pointer)}{@render control(data, field)}{/each}
              </div>
            </details>
          {/if}
        </Card>
      {/each}
    </div>
    <p class="muted">{t("system.settings.elsewhere")}</p>
    {#if changes > 0}
      <div class="bar">
        <p role="status">{t("system.settings.unsaved", { count: changes })}</p>
        <Button onclick={discard} disabled={saving}>{t("system.settings.discard")}</Button>
        <Button variant="primary" busy={saving} disabledReason={blocked("admin")} onclick={() => void save(data)}>
          {t("system.settings.save")}
        </Button>
      </div>
    {/if}
  {/snippet}
</Load>

<NinaImport />

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 18rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  .advanced {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
  }

  .muted,
  .note {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }

  .note,
  .problem {
    font-weight: var(--weight-strong);
  }

  .problem {
    color: var(--color-danger);
    overflow-wrap: anywhere;
  }

  .bar {
    position: sticky;
    bottom: 0;
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    align-items: center;
    gap: var(--space-2);
    padding: var(--space-2);
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: var(--radius-card);
    background: var(--color-surface);
  }

  .bar p {
    margin-right: auto;
  }
</style>
