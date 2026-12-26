<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The installed plugins: state, update, on and off, details and removal. */
  import { api, unwrap } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { permissionLines } from "$core/permissions";
  import { Badge, Button, Card, Dialog, EmptyState, confirm } from "$ui";
  import { blocked } from "./common";
  import Load from "./Load.svelte";
  import PluginProgress from "./PluginProgress.svelte";
  import type { Plugin, PluginStore } from "./plugin-store.svelte";

  let { store }: { store: PluginStore } = $props();

  const tone = { running: "success", starting: "info", stopping: "info", stopped: "neutral", failed: "danger" } as const;

  let log = $state.raw<{ name: string; text: string } | null>(null);
  let logOpen = $state(false);

  function stateText(plugin: Plugin): string {
    if (plugin.state.state === "running" && plugin.health?.ok === false) return t("system.plugins.state.trouble");
    if (plugin.state.state === "stopped" && !plugin.enabled) return t("system.plugins.state.off");
    return t(`system.plugins.state.${plugin.state.state}`);
  }

  const busy = $derived(store.working === null ? undefined : t("system.plugins.busy"));
  const reason = (plugin: Plugin, scope: "control" | "admin" = "admin") =>
    blocked(scope) ?? busy ?? (plugin.inUse ? t("system.plugins.inUse") : undefined);

  /** The name of a button for people who hear it without its card. */
  const named = (action: string, plugin: Plugin) =>
    t("system.plugins.buttonOf", { action: t(`system.plugins.${action}`), plugin: plugin.name });

  async function showLog(plugin: Plugin): Promise<void> {
    log = { name: plugin.name, text: t("system.loading") };
    logOpen = true;
    let text: string;
    try {
      const params = { path: { id: plugin.id }, query: { tail: 300 } };
      const { lines } = await unwrap(api.GET("/plugins/{id}/logs", { params }));
      text = lines.length > 0 ? lines.join("\n") : t("system.plugins.logEmpty");
    } catch (error) {
      text = problemText(error);
    }
    log = { name: plugin.name, text };
  }

  async function remove(plugin: Plugin): Promise<void> {
    const sure = await confirm({
      title: t("system.plugins.removeQuestion", { plugin: plugin.name }),
      message: t("system.plugins.removeText"),
      confirmLabel: t("system.plugins.remove"),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (sure) await store.remove(plugin.id);
  }
</script>

<Load res={store.installed}>
  {#snippet children(data)}
    <div class="grid">
      {#each data as plugin (plugin.id)}
        {const update = $derived(store.update(plugin))}
        {const steps = $derived([...(plugin.extensions?.instructions ?? []), ...(plugin.extensions?.triggers ?? [])])}
        <Card title={plugin.name} level={3}>
          <p class="muted">
            {t("system.plugins.versionAndOrigin", {
              version: plugin.version,
              origin: t(`system.plugins.origin.${plugin.trust}`),
            })}
          </p>
          <p><Badge label={stateText(plugin)} tone={plugin.health?.ok === false ? "warning" : tone[plugin.state.state]} /></p>
          {#if plugin.state.error}<p class="problem">{plugin.state.error}</p>{/if}
          {#if plugin.health?.ok === false && plugin.health.message}<p>{plugin.health.message}</p>{/if}
          {#if update}<p>{t("system.plugins.updateAvailable", { version: update.version })}</p>{/if}
          <div class="actions">
            {#if update}
              <Button variant="primary" aria-label={named("update", plugin)} disabledReason={reason(plugin)} onclick={() => void store.updateNow(plugin.id)}>
                {t("system.plugins.update")}
              </Button>
            {/if}
            {#if !plugin.enabled && plugin.state.state === "stopped"}
              <Button aria-label={named("turnOn", plugin)} disabledReason={reason(plugin)} onclick={() => void store.turnOn(plugin.id)}>
                {t("system.plugins.turnOn")}
              </Button>
            {:else}
              {#if plugin.state.state === "stopped" || plugin.state.state === "failed"}
                <Button aria-label={named("start", plugin)} disabledReason={reason(plugin, "control")} onclick={() => void store.start(plugin.id)}>
                  {t("system.plugins.start")}
                </Button>
              {/if}
              <Button aria-label={named("turnOff", plugin)} disabledReason={reason(plugin)} onclick={() => void store.turnOff(plugin.id)}>
                {t("system.plugins.turnOff")}
              </Button>
            {/if}
          </div>
          <PluginProgress {store} id={plugin.id} />
          <details>
            <summary>{t("system.plugins.details")}</summary>
            <p>{t("core.plugin.may")}</p>
            <ul>
              {#each permissionLines(plugin.scope, plugin.permissions) as line (line)}<li>{line}</li>{/each}
            </ul>
            {#if steps.length > 0}
              <p>{t("system.plugins.addsSteps", { steps: steps.map((step) => step.name).join(", ") })}</p>
            {/if}
            <p class="muted">{t("system.plugins.licence", { licence: plugin.license })}</p>
            <p><a href={plugin.repository} target="_blank" rel="noreferrer">{t("system.plugins.homepage")}</a></p>
            <div class="actions">
              <Button onclick={() => void showLog(plugin)}>{t("system.plugins.log")}</Button>
              {#if plugin.previousVersion}
                <Button disabledReason={reason(plugin)} onclick={() => void store.rollback(plugin.id)}>
                  {t("system.plugins.rollback", { version: plugin.previousVersion })}
                </Button>
              {/if}
              <Button variant="danger" disabledReason={reason(plugin)} onclick={() => void remove(plugin)}>
                {t("system.plugins.remove")}
              </Button>
            </div>
          </details>
        </Card>
      {:else}
        <EmptyState icon="plugin" title={t("system.plugins.none")} message={t("system.plugins.noneHint")} />
      {/each}
    </div>
    {#if store.ended && "outcome" in store.ended && store.ended.outcome === "removed"}
      <p role="status">{t("system.plugins.ended.removed")}</p>
    {/if}
  {/snippet}
</Load>

<Dialog
  bind:open={logOpen}
  size="large"
  title={t("system.plugins.logOf", { plugin: log?.name ?? "" })}
  closeLabel={t("system.close")}
>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <pre tabindex="0">{log?.text ?? ""}</pre>
</Dialog>

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 22rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  p,
  ul {
    overflow-wrap: anywhere;
  }

  ul {
    margin: 0;
    padding-inline-start: var(--space-4);
  }

  details > * {
    margin-block: var(--space-2);
  }

  pre {
    margin: 0;
    max-height: 60vh;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .problem {
    color: var(--color-danger);
  }
</style>
