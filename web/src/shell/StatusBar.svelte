<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { formatNumber } from "$core/format";
  import { guiderState } from "$core/guider.svelte";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Icon, IconButton, type IconName } from "$ui";
  import { jobName } from "./alerts";
  import { areaOfJob } from "./routes";
  import StopSlot from "./StopSlot.svelte";
  import { theme } from "./theme.svelte";

  const sequence = resource((signal) => unwrap(api.GET("/sequencer/state", { signal })), {
    topics: ["sequence.state"],
  });
  const jobs = resource(
    (signal) => unwrap(api.GET("/jobs", { params: { query: { state: "running" } }, signal })),
    { topics: ["job.created", "job.finished"] },
  );
  const guider = guiderState();
  const safety = resource(
    (signal) => unwrap(api.GET("/devices/safety-monitor/state", { signal })),
    { topics: ["safety.changed", "device.connected", "device.disconnected", "device.faulted"] },
  );

  const online = $derived(session.phase === "online");
  const name = $derived(session.info?.instance.name ?? "");
  const host = $derived(session.info?.hostname ?? "");

  interface Chip {
    href: string;
    icon: IconName;
    text: string;
    strong?: boolean;
    danger?: boolean;
  }

  const activity = $derived.by((): Chip | null => {
    if (sequence.data?.status === "running") {
      return { href: "#/sequence", icon: "sequence", text: t("shell.sequence.running"), strong: true };
    }
    const job = jobs.data?.items[0];
    if (job) return { href: `#/${areaOfJob(job.kind)}`, icon: "play", text: jobName(job.kind), strong: true };
    const status = sequence.data?.status;
    if (!status || status === "ready") return null;
    return {
      href: "#/sequence",
      icon: "sequence",
      text: t(`shell.sequence.${status}`),
      strong: status === "failed",
    };
  });
  // Equipment that is not connected takes no room here.
  const guiding = $derived.by((): Chip | null => {
    const state = guider.data?.state;
    if (!state || state === "disconnected") return null;
    const rms = guider.data?.rms?.totalArcsec;
    const label = t(`shell.guider.${state}`);
    return {
      href: "#/guiding",
      icon: "guider",
      text: state === "guiding" && rms != null ? `${label} ${formatNumber(rms, 2)}″` : label,
      strong: state === "lostLock" || state === "failed",
    };
  });
  const safe = $derived.by((): Chip | null => {
    const data = safety.data;
    // A monitor that dropped out is a warning, unlike one that was never connected.
    if (!data || (!data.connected && !data.faulted)) return null;
    const value = data.connected ? data.status?.safe : undefined;
    const key = !data.connected ? "lost" : value === true ? "safe" : value === false ? "unsafe" : "unknown";
    const danger = key === "lost" || key === "unsafe";
    return {
      href: "#/equipment",
      icon: danger ? "alert" : "safety",
      text: t(`shell.safety.${key}`),
      strong: danger,
      danger,
    };
  });
  // Keyed by name: a job of the guider and the guider itself lead to the same page.
  const chips = $derived(
    Object.entries({ activity, guiding, safe }).flatMap(([key, chip]) => (chip ? [{ key, ...chip }] : [])),
  );
</script>

<header class={["bar", !online && "offline"]}>
  <div class="who">
    <Icon name={online ? "connect" : "disconnect"} />
    <span class="name">
      <span class="sr-only">{t(online ? "shell.connected" : "shell.notConnected")}</span>
      {name}{#if host}<span class="host">{` · ${host}`}</span>{/if}
    </span>
  </div>
  {#if chips.length > 0}
  <ul class="chips" aria-label={t("shell.status")}>
    {#each chips as chip (chip.key)}
      <li>
        <a href={chip.href} class={[chip.strong && "strong", chip.danger && "danger"]}>
          <Icon name={chip.icon} size={18} />
          <span>{chip.text}</span>
        </a>
      </li>
    {/each}
  </ul>
  {/if}
  <div class="actions">
    <IconButton
      icon="night"
      label={t("shell.nightSwitch")}
      pressed={theme.current === "night"}
      onclick={() => theme.toggleNight()}
    />
    <StopSlot />
  </div>
</header>

<style>
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1) var(--space-3);
    padding: var(--space-2);
    background: var(--color-surface);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
  }

  /* Last known values, not current ones. */
  .offline .chips a {
    border: var(--stroke-line) dashed var(--color-warning);
  }

  .who {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    flex: 1 1 0;
    min-width: 0;
    font-weight: var(--weight-strong);
  }

  .name {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .bar:not(.offline) .who :global(svg) {
    color: var(--color-success);
  }

  a.strong.danger {
    color: var(--color-danger);
    border-color: currentColor;
  }

  a:hover {
    background: var(--color-hover);
  }

  .host {
    color: var(--color-ink-muted);
    font-weight: var(--weight-body);
  }

  .actions {
    margin-inline-start: auto;
    display: flex;
    align-items: center;
    gap: var(--space-2);
  }

  .chips {
    display: flex;
    order: 3;
    flex: 1 1 100%;
    gap: var(--space-2);
    list-style: none;
    min-width: 0;
  }

  li {
    flex: 1 1 0;
    min-width: 0;
  }

  a {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--space-1);
    min-height: var(--hit-min);
    padding: 0 var(--space-1);
    border: var(--stroke-line) solid transparent;
    border-radius: var(--radius-control);
    color: var(--color-ink);
    text-decoration: none;
    font-size: var(--text-caption);
    line-height: 1.2;
    text-align: center;
  }

  a span {
    overflow: hidden;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    overflow-wrap: anywhere;
  }

  a.strong {
    background: var(--color-raised);
    color: var(--color-accent);
    font-weight: var(--weight-strong);
  }

  /* A tablet held upright has the height for a second row, like a phone. */
  @media (min-width: 900px), (min-width: 600px) and (max-height: 500px) {
    .bar {
      flex-wrap: nowrap;
    }

    .who {
      flex: 1 1 12rem;
    }

    .chips {
      order: 0;
      flex: 1 1 0;
    }
  }

  @media (min-width: 1050px) {
    .bar {
      padding-inline: var(--space-5);
    }

    .chips {
      flex: 0 1 auto;
      gap: var(--space-3);
    }

    li {
      flex: 0 1 auto;
    }

    a {
      gap: var(--space-2);
      padding-inline: var(--space-2);
      font-size: var(--text-label);
    }

    a:not(.strong) :global(svg) {
      color: var(--color-ink-muted);
    }
  }

  /* Landscape phone: one row to save height; the connection icon stands for the name. */
  @media (max-height: 500px) and (min-width: 600px) {
    .who {
      flex: none;
    }

    .name {
      position: absolute;
      width: 1px;
      height: 1px;
      clip-path: inset(50%);
    }
  }
</style>
