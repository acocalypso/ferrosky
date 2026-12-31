<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Combined devices with their members and rules. A new one starts with its first member. */
  import { api, unwrap } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { Button, Select, TextInput } from "$ui";
  import { free, HUB_KINDS, newHub, SENSORS, withMinSafe, withoutMember, withSource, type Hub, type HubKind, type Known } from "./hubs";

  interface Props {
    hubs: Hub[];
    help?: string | undefined;
    error?: string | undefined;
    disabled: boolean;
    onchange: (hubs: Hub[]) => void;
  }
  let { hubs, help, error, disabled, onchange }: Props = $props();

  const PATHS = { safetyMonitor: "safety-monitor", weather: "weather", switch: "switch" } as const;
  let known = $state.raw<Known | undefined>();
  async function search() {
    known = undefined;
    // A driver that fails takes only its own kind away.
    const find = async (kind: HubKind) => {
      try {
        return (await unwrap(api.POST("/devices/{kind}/rescan", { params: { path: { kind: PATHS[kind] } } }))).items;
      } catch {
        return [];
      }
    };
    const [safetyMonitor, weather, box] = [await find("safetyMonitor"), await find("weather"), await find("switch")];
    known = { safetyMonitor, weather, switch: box } as Known;
  }
  let asked = false;
  $effect(() => {
    if (asked || disabled) return;
    asked = true;
    void search();
  });

  const nameOf = (hub: Hub, id: string) => known?.[hub.kind].find((device) => device.id === id)?.displayName ?? id;
  const change = (id: string, next: Hub) => onchange(hubs.map((hub) => (hub.id === id ? next : hub)));
  const options = (kind: HubKind, members: string[] = []) =>
    free(known, kind, members).map((device) => ({ value: device.id, label: device.displayName }));
  const kinds = $derived(HUB_KINDS.filter(({ kind }) => free(known, kind).length > 0));

  let nameless = $state("");
  function rename(hub: Hub, name: string) {
    nameless = name ? "" : hub.id;
    if (name) change(hub.id, { ...hub, name });
  }
  function raise(hub: Hub, index: number) {
    const members = [...hub.members];
    members.splice(index - 1, 0, ...members.splice(index, 1));
    change(hub.id, { ...hub, members });
  }
  const safeRules = (hub: Hub) => [
    { value: "", label: t("profile.hub-safe-all") },
    ...hub.members
      .map((_, index) => index + 1)
      .filter((number) => number < hub.members.length || number === hub.minSafe)
      .map((number) => ({
        value: String(number),
        label: t("profile.hub-safe-some", { number: String(number), count: String(hub.members.length) }),
      })),
  ];
</script>

{#if help}<p>{help}</p>{/if}
{#each hubs as hub (hub.id)}
  <fieldset {disabled}>
    <legend>{t(HUB_KINDS.find((it) => it.kind === hub.kind)?.name ?? "profile.hubs")}</legend>
    <TextInput label={t("profile.hub-name")} value={hub.name} {disabled} maxlength={200} error={nameless === hub.id ? t("core.error.value-empty") : undefined} onchange={(name) => rename(hub, name.trim())} />
    <div>
      <span>{t("profile.hub-members")}</span>
      <ol>
        {#each hub.members as id, index (id)}
          <li>
            <div class="member">
              <span class="name">{nameOf(hub, id)}</span>
              {#if !disabled && hub.kind === "weather" && index > 0}
                <Button variant="ghost" aria-label={t("profile.hub-up-named", { name: nameOf(hub, id) })} onclick={() => raise(hub, index)}>{t("profile.hub-up")}</Button>
              {/if}
              {#if !disabled && hub.members.length > 1}
                <Button variant="ghost" aria-label={t("profile.hub-member-remove-named", { name: nameOf(hub, id) })} onclick={() => change(hub.id, withoutMember(hub, id))}>{t("profile.hub-member-remove")}</Button>
              {/if}
            </div>
          </li>
        {/each}
      </ol>
    </div>
    {#if !disabled}
      {#if options(hub.kind, hub.members).length > 0}
        <Select
          label={t("profile.hub-member-add")}
          value=""
          options={options(hub.kind, hub.members)}
          placeholder={t("profile.none")}
          closeLabel={t("system.close")}
          emptyText=""
          onchange={(id) => change(hub.id, { ...hub, members: [...hub.members, id] })}
        />
      {:else}
        <small role="status">{t(known ? "profile.hub-none-found" : "profile.hub-searching")}</small>
      {/if}
    {/if}
    {#if hub.kind === "safetyMonitor" && (hub.members.length > 1 || hub.minSafe !== undefined)}
      <Select
        label={t("profile.hub-safe-when")}
        help={t("profile.hub-safe-help")}
        value={hub.minSafe === undefined ? "" : String(hub.minSafe)}
        options={safeRules(hub)}
        placeholder=""
        closeLabel={t("system.close")}
        emptyText=""
        {disabled}
        onchange={(count) => change(hub.id, withMinSafe(hub, count ? Number(count) : null))}
      />
    {:else if hub.kind === "weather"}
      <small>{t("profile.hub-weather-rule")}</small>
      {#if hub.members.length > 1}
        <details>
          <summary>{t("profile.hub-sources")}</summary>
          <div class="sources">
            {#each SENSORS as [sensor, name] (sensor)}
              <Select
                label={t(name)}
                value={hub.sensorSources?.[sensor] ?? ""}
                options={[{ value: "", label: t("profile.hub-source-first") }, ...hub.members.map((id) => ({ value: id, label: nameOf(hub, id) }))]}
                placeholder=""
                closeLabel={t("system.close")}
                emptyText=""
                {disabled}
                onchange={(id) => change(hub.id, withSource(hub, sensor, id))}
              />
            {/each}
          </div>
        </details>
      {/if}
    {/if}
    {#if !disabled}
      <Button variant="ghost" aria-label={t("profile.hub-remove-named", { name: hub.name })} onclick={() => onchange(hubs.filter((other) => other.id !== hub.id))}>{t("profile.hub-remove")}</Button>
    {/if}
  </fieldset>
{/each}
{#if error}<p class="problem" role="alert">{error}</p>{/if}
{#if !disabled}
  <h5>{t("profile.hub-new-title")}</h5>
  {#each kinds as { kind, name } (kind)}
    <Select
      label={t(name)}
      value=""
      options={options(kind)}
      placeholder={t("profile.none")}
      closeLabel={t("system.close")}
      emptyText=""
      onchange={(id) => onchange([...hubs, newHub(hubs, kind, t("profile.hub-new", { number: String(hubs.length + 1) }), id)])}
    />
  {:else}
    {#if known}<p role="status">{t("profile.hub-nothing-found")}</p>{/if}
  {/each}
  <div>
    <Button icon="search" busy={!known} onclick={search}>{t(known ? "profile.hub-search" : "profile.hub-searching")}</Button>
  </div>
{/if}

<style>
  fieldset {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
    margin: 0;
    padding: var(--space-3);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-card);
  }

  ol {
    margin: 0;
    padding-inline-start: 1.5em;
  }

  .member {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 var(--space-2);
    min-height: var(--hit-min);
  }

  .name {
    flex: 1 1 10rem;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .sources {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 14rem), 1fr));
    gap: var(--space-3);
    padding-top: var(--space-2);
  }

  small {
    color: var(--color-ink-muted);
  }

  h5 {
    margin: 0;
    font-size: inherit;
  }

  .problem {
    color: var(--color-danger);
  }
</style>
