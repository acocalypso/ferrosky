<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import type { Job } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, Card, ErrorState, Skeleton, Stat } from "$ui";
  import { actions, blocked, type FilterWheelState } from "./live.svelte";
  import Progress from "./Progress.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";

  interface Props {
    state: FilterWheelState;
    jobs: Job[];
    reload: () => void;
  }
  let { state: device, jobs, reload }: Props = $props();

  const filters = resource(
    (signal) => unwrap(api.GET("/devices/filter-wheel/filters", { signal })),
    { topics: ["filterWheel.changed", "device.connected", "settings.changed", "profile.activated"] },
  );
  const act = actions(() => {
    reload();
    void filters.reload();
  });
  const status = $derived(device.status);
  const reason = $derived(blocked());
  const job = $derived(jobs.find((j) => j.resources.includes("filterWheel")));
  const moving = $derived(Boolean(status?.moving || job || act.busy("select")));

  function select(filter: string) {
    act.job("select", () => unwrap(api.POST("/devices/filter-wheel/select", { body: { filter } })));
  }
  function cancel() {
    const id = job?.id;
    if (id) void act.run("cancel", () => unwrap(api.DELETE("/jobs/{id}", { params: { path: { id } } })));
  }
</script>

<Card title={t("equipment.kind.filterWheel")}>
  <p class="name">{device.device?.displayName}</p>
  <Stat label={t("equipment.inBeam")} value={status?.moving ? t("equipment.moving") : status?.filterName} missingText={t("equipment.noValue")} />
  {#if moving}
    <Progress label={t("equipment.moving")} fraction={job?.progress.fraction} {...job ? { haltLabel: t("equipment.cancel"), onhalt: cancel, halting: act.busy("cancel"), reason } : {}} />
  {/if}
  {#if filters.data}
    {#if filters.data.length === 0}
      <p>{t("equipment.noFilters")}</p>
    {:else}
      <div class="filters">
        {#each filters.data as filter (filter.id)}
          <Button variant={filter.current ? "primary" : "secondary"} {...filter.current ? { icon: "check" as const } : {}} aria-pressed={filter.current} disabled={moving} {...reason ? { disabledReason: reason } : {}} onclick={() => !filter.current && select(filter.id)}>{filter.name}</Button>
        {/each}
      </div>
    {/if}
  {:else if filters.error}
    <ErrorState title={t("equipment.loadFailed")} message={problemText(filters.error)} retryLabel={t("equipment.retry")} onretry={() => void filters.reload()} />
  {:else}
    <Skeleton label={t("equipment.loading")} />
  {/if}
  <DeviceSettings kind="filterWheel" />
</Card>

<style>
  .name {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }
  .filters {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(6.5rem, 1fr));
    gap: var(--space-2);
  }
  .filters :global(.fs-btn) {
    overflow-wrap: anywhere;
    min-width: 0;
  }
</style>
