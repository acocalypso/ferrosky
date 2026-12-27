<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Plate solving: which programs can solve, and the star catalogue of the built-in one. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatBytes, formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Card, ProgressBar, confirm } from "$ui";
  import { blocked, fail } from "./common";
  import Load from "./Load.svelte";

  type Package = Schemas["SolverPackage"];

  const solvers = resource((signal) => unwrap(api.GET("/platesolve/solvers", { signal })), {
    topics: ["platesolve.solversChanged", "job.created", "job.progress", "job.finished"],
    // Only the installation changes anything here; its steps are read every second.
    reduce: (data, event) => {
      if (event.topic === "platesolve.solversChanged") return undefined;
      const job = event.data as { kind?: string };
      return job.kind?.startsWith("platesolve.skyshot") && event.topic !== "job.progress" ? undefined : data;
    },
  });
  const skyshot = $derived(solvers.data?.solvers.find((solver) => solver.kind === "skyshot"));
  const installing = $derived(skyshot?.state.state === "installing" ? skyshot.state : undefined);
  const reason = $derived(blocked("admin"));
  let busy = $state(false);

  $effect(() => {
    if (!installing) return;
    const timer = setInterval(() => !solvers.loading && void solvers.reload(), 1000);
    return () => clearInterval(timer);
  });

  async function run(request: () => Promise<unknown>) {
    busy = true;
    try {
      await request();
      await solvers.reload();
    } catch (error) {
      fail(error);
    } finally {
      busy = false;
    }
  }

  const packageName = (id: string) => t(`profile.solver-skyshot-package-${id}`);
  const installed = (each: Package) => skyshot?.installedPackages.find((p) => p.package === each.package);
  const missing = (each: Package) =>
    each.requires != null && !skyshot?.installedPackages.some((p) => p.package === each.requires);

  async function remove(each: Package) {
    const sure = await confirm({
      title: t("profile.solver-skyshot-confirm-remove"),
      message: packageName(each.package),
      confirmLabel: t("profile.solver-skyshot-remove"),
      cancelLabel: t("profile.solver-skyshot-keep"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (sure) {
      await run(() =>
        unwrap(api.DELETE("/platesolve/solvers/skyshot/packages/{package}", { params: { path: { package: each.package } } })),
      );
    }
  }

  const PROGRAMS = ["skyshot", "arcsec", "astap"] as const;
  const NAMES = { skyshot: "Skyshot", arcsec: "Arcsec", astap: "ASTAP" };
  const ready = (kind: string) => solvers.data?.configured.some((each) => each === kind) === true;
</script>

<Load res={solvers}>
  {#snippet children()}
    <Card title={t("system.solvers.title")} level={3}>
      <ul class="programs">
        {#each PROGRAMS as kind (kind)}
          <li>
            <div>
              <strong>{NAMES[kind]}</strong>
              <p class="muted">{t(`profile.solver-role-${kind}`)}</p>
            </div>
            <Badge
              label={t(ready(kind) ? "profile.solver-state-ready" : "profile.solver-state-missing")}
              tone={ready(kind) ? "success" : "neutral"}
            />
          </li>
        {/each}
      </ul>
      <p class="muted">{t("system.solvers.paths")}</p>
    </Card>

    <Card title={t("system.solvers.catalogue")} level={3}>
      {#if !skyshot}
        <p>{t("profile.solver-skyshot-unavailable")}</p>
      {:else}
        {#if installing}
          <ProgressBar
            label={t("profile.solver-skyshot-installing", {
              package: packageName(installing.package),
              step: t(`profile.solver-skyshot-phase-${installing.phase}`),
            })}
            value={installing.bytes}
            max={Math.max(installing.total, 1)}
            valueText={t("system.solvers.progress", { done: formatBytes(installing.bytes), total: formatBytes(installing.total) })}
          />
          <Button
            busy={busy}
            disabledReason={reason}
            onclick={() => void run(() => unwrap(api.DELETE("/jobs/{id}", { params: { path: { id: installing.jobId } } })))}
          >
            {t("profile.solver-skyshot-cancel")}
          </Button>
        {:else if skyshot.state.state === "error"}
          <p class="problem" role="alert">{t("profile.solver-skyshot-error", { error: skyshot.state.message })}</p>
        {:else if skyshot.state.state === "notInstalled"}
          <p>{t("profile.solver-skyshot-not-installed")}</p>
        {/if}
        {#if skyshot.lastError && !installing}
          <p class="problem" role="alert">{t("profile.solver-skyshot-last-error", { error: skyshot.lastError })}</p>
        {/if}
        <p class="muted">
          {t("profile.solver-skyshot-licence")}
          {#if skyshot.dataLicence?.url}
            <a href={skyshot.dataLicence.url} target="_blank" rel="noreferrer">{t("profile.solver-skyshot-licence-link")}</a>
          {/if}
        </p>
        <ul class="programs">
          {#each skyshot.availablePackages as each (each.package)}
            {const here = $derived(installed(each))}
            <li>
              <div>
                <strong>{packageName(each.package)}</strong>
                {#if here}
                  <Badge
                    label={t(here.active ? "profile.solver-skyshot-in-use" : "profile.solver-skyshot-installed")}
                    tone={here.active ? "success" : "neutral"}
                  />
                {/if}
                <p class="muted">
                  {t("system.solvers.package", {
                    download: formatBytes(each.downloadBytes),
                    disk: formatBytes(each.installedBytes),
                    min: formatNumber(each.fovMinDeg, 1),
                    max: formatNumber(each.fovMaxDeg, 0),
                  })}
                </p>
              </div>
              {#if here}
                <Button {busy} disabledReason={reason} onclick={() => void remove(each)}>
                  {t("profile.solver-skyshot-remove")}
                </Button>
              {:else if !installing}
                <Button
                  variant={each.recommended ? "primary" : "secondary"}
                  {busy}
                  disabledReason={reason ?? (missing(each) ? t("profile.solver-skyshot-needs-full") : undefined)}
                  onclick={() =>
                    void run(() => unwrap(api.POST("/platesolve/solvers/skyshot/install", { body: { package: each.package } })))}
                >
                  {t("system.solvers.install", { size: formatBytes(each.downloadBytes - (each.partialBytes ?? 0)) })}
                </Button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </Card>
  {/snippet}
</Load>
{#if solvers.data && solvers.error}<p class="problem">{problemText(solvers.error)}</p>{/if}

<style>
  .programs {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .programs li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }

  .programs div {
    flex: 1 1 14rem;
    min-width: 0;
  }

  .muted {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }

  .problem {
    color: var(--color-danger);
    overflow-wrap: anywhere;
  }
</style>
