<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { formatBytes, formatDuration, formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Card, Icon, Stat } from "$ui";
  import type { IconName } from "$ui";
  import Load from "./Load.svelte";
  import Power from "./Power.svelte";
  import { diskFor, diskLevel } from "./logic";

  let { parts }: { parts: string[] } = $props();

  const ICONS: Record<string, IconName> = {
    safety: "park",
    jobs: "play",
    events: "alert",
    site: "target",
    settings: "settings",
    files: "image",
    notifications: "info",
    access: "connect",
    instances: "switch",
    plugins: "plugin",
    update: "download",
    diagnostics: "info",
  };

  let loadedAt = $state(Date.now());
  const info = resource(async (signal) => {
    const data = await unwrap(api.GET("/system/info", { signal }));
    loadedAt = Date.now();
    return data;
  });
  const metrics = resource((signal) => unwrap(api.GET("/system/metrics", { signal })));
  const profile = resource((signal) => unwrap(api.GET("/profiles/active", { signal })), {
    topics: ["settings.changed", "profile.activated"],
  });

  // The daemon sends no events for these readings: read them while the page is looked at.
  let now = $state(Date.now());
  $effect(() => {
    const clock = setInterval(() => (now = Date.now()), 1000);
    const readings = setInterval(() => {
      if (!document.hidden && !metrics.loading) void metrics.reload();
    }, 10_000);
    return () => {
      clearInterval(clock);
      clearInterval(readings);
    };
  });

  const disks = $derived(metrics.data?.hardware?.disks ?? []);
  const directory = $derived(
    (profile.data?.settings as { imaging?: { directory?: string | null } } | undefined)?.imaging?.directory ??
      info.data?.dataDir,
  );
  // The computer names the folder and its volume itself; an older one leaves both to a guess.
  const images = $derived(metrics.data?.images);
  const imageDisk = $derived(diskFor(images?.directory ?? directory, disks));
  const low = $derived(imageDisk ? diskLevel(imageDisk) : "ok");
</script>

<div class="overview">
  {#if images?.missing}
    <p class="warning" role="alert">
      <Icon name="alert" />
      <span>{t("system.disk.missing", { wanted: images.missing, folder: images.directory })}</span>
    </p>
  {/if}
  {#if low !== "ok" && imageDisk}
    <p class="warning {low}" role="alert">
      <Icon name="alert" />
      <span>{t("system.disk.low", { free: formatBytes(imageDisk.availableBytes), mount: imageDisk.mountPoint })}</span>
    </p>
  {/if}

  <nav aria-label={t("system.parts")}>
    <ul>
      {#each parts as part (part)}
        <li><a href="#/system/{part}"><Icon name={ICONS[part] ?? "info"} /><span>{t(`system.part.${part}`)}</span></a></li>
      {/each}
    </ul>
  </nav>

  <div class="grid">
    <Card title={t("system.daemon")}>
      <Load res={info}>
        {#snippet children(data)}
          <dl>
            <dt>{t("system.version")}</dt>
            <dd>{data.version} (API {data.apiVersion})</dd>
            <dt>{t("system.instance")}</dt>
            <dd>{data.instance.name}</dd>
            <dt>{t("system.host")}</dt>
            <dd>{data.hostname ?? "-"} ({data.os}, {data.arch})</dd>
            <dt>{t("system.uptime")}</dt>
            <dd>{formatDuration(data.uptimeS + Math.max(0, now - loadedAt) / 1000)}</dd>
          </dl>
        {/snippet}
      </Load>
    </Card>

    <Card title={t("system.load")}>
      <Load res={metrics}>
        {#snippet children(data)}
          <div class="stats">
            {#if data.hostCpuPercent != null}
              <Stat label={t("system.hostCpu")} value={formatNumber(data.hostCpuPercent, 0)} unit="%" />
            {/if}
            {#if data.hostAvailableMemoryBytes != null && data.hostTotalMemoryBytes != null}
              <Stat
                label={t("system.hostMemory")}
                value={formatBytes(data.hostTotalMemoryBytes - data.hostAvailableMemoryBytes)}
                hint={t("system.memoryOf", { total: formatBytes(data.hostTotalMemoryBytes) })}
              />
            {/if}
            <Stat label={t("system.cpu")} value={data.processCpuPercent == null ? null : formatNumber(data.processCpuPercent, 0)} unit="%" missingText={t("system.noReading")} />
            <Stat
              label={t("system.memory")}
              value={data.processResidentMemoryBytes == null ? null : formatBytes(data.processResidentMemoryBytes)}
              hint={data.hostTotalMemoryBytes ? t("system.memoryOf", { total: formatBytes(data.hostTotalMemoryBytes) }) : undefined}
              missingText={t("system.noReading")}
            />
            {#each data.hardware?.temperatures ?? [] as sensor, index (index)}
              <Stat label={sensor.label} value={formatNumber(sensor.temperatureC, 1)} unit="°C" />
            {/each}
          </div>
          {#if !data.hardware?.temperatures?.length}<p class="muted">{t("system.noTemperature")}</p>{/if}
        {/snippet}
      </Load>
    </Card>

    <Card title={t("system.disk.title")}>
      <Load res={metrics}>
        {#snippet children()}
          {#if directory}<p class="muted">{t("system.disk.images", { path: images?.directory ?? directory })}</p>{/if}
          {#if images?.source === "drive"}<p class="muted">{t("system.disk.drive")}</p>{/if}
          <ul class="disks">
            {#each disks as disk (disk.mountPoint)}
              {const level = $derived(diskLevel(disk))}
              <li>
                <strong>{disk.mountPoint}</strong>
                <span class="tabular">{t("system.disk.free", { free: formatBytes(disk.availableBytes), total: formatBytes(disk.totalBytes) })}</span>
                {#if disk === imageDisk}<Badge label={t("system.disk.here")} tone="info" />{/if}
                {#if level !== "ok"}<Badge label={t("system.disk.almostFull")} tone={level} />{/if}
              </li>
            {:else}
              <li class="muted">{t("system.disk.none")}</li>
            {/each}
          </ul>
        {/snippet}
      </Load>
    </Card>

    <Power />
  </div>
</div>

<style>
  .overview {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    min-width: 0;
  }

  .warning {
    display: flex;
    gap: var(--space-2);
    padding: var(--space-3);
    border: var(--stroke-focus) solid currentcolor;
    border-radius: var(--radius-card);
    color: var(--color-warning);
    font-weight: var(--weight-strong);
    overflow-wrap: anywhere;
  }

  .warning.danger {
    color: var(--color-danger);
  }

  ul {
    list-style: none;
  }

  nav ul {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 13.5rem), 1fr));
    gap: var(--space-2);
  }

  nav a {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    height: 100%;
    min-height: var(--control-height);
    padding: var(--space-2) var(--space-3);
    background: var(--color-surface);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-control);
    color: var(--color-ink);
    font-weight: var(--weight-strong);
    text-decoration: none;
  }

  nav a:hover {
    background: var(--color-hover);
  }

  nav a :global(svg) {
    color: var(--color-accent);
  }

  nav a::after {
    content: "";
    margin-inline-start: auto;
    width: 0.45rem;
    height: 0.45rem;
    flex: none;
    border: solid var(--color-ink-muted);
    border-width: 2px 2px 0 0;
    transform: rotate(45deg);
  }

  nav a span {
    min-width: 0;
    overflow-wrap: anywhere;
    hyphens: auto;
  }

  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 18rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  dl {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: var(--space-1) var(--space-3);
  }

  dt,
  .muted {
    color: var(--color-ink-muted);
  }

  dd,
  .muted,
  .disks li {
    overflow-wrap: anywhere;
  }

  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(8rem, 1fr));
    gap: var(--space-3);
  }

  .disks {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .disks li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1) var(--space-3);
  }
</style>
