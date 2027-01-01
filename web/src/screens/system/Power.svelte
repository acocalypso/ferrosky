<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Start Ferrosky again, and restart or shut down the computer it runs on. */
  import { api, unwrap } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, Card, confirm, toast } from "$ui";
  import { blocked } from "./common";

  type Action = "restart" | "reboot" | "off";
  const ACTIONS: readonly Action[] = ["restart", "reboot", "off"];
  const ASK: Record<Action, string> = {
    restart: "system.power.askRestart",
    reboot: "system.power.askReboot",
    off: "system.power.askOff",
  };
  const DONE: Record<Action, string> = {
    restart: "system.power.restarting",
    reboot: "system.power.rebooting",
    off: "system.power.ending",
  };

  const capabilities = resource((signal) => unwrap(api.GET("/system/capabilities", { signal })));
  const reason = $derived(blocked("admin"));
  // An older Ferrosky does not say whether it may, and answers the request itself.
  const host = $derived(capabilities.data?.hostPower !== false);
  let busy = $state(false);

  function send(action: Action): Promise<unknown> {
    if (action === "restart") return unwrap(api.POST("/system/restart"));
    return unwrap(api.POST(action === "reboot" ? "/system/host/reboot" : "/system/host/shutdown"));
  }

  async function run(action: Action): Promise<void> {
    busy = true;
    try {
      // Without an answer the question is asked without the hint.
      const jobs = await unwrap(api.GET("/jobs", { params: { query: { state: "running" } } })).catch(() => null);
      const working = (jobs?.items.length ?? 0) > 0;
      const yes = await confirm({
        title: t("system.power.ask", { action: t(`system.power.${action}`) }),
        message: working ? `${t("system.power.busy")} ${t(ASK[action])}` : t(ASK[action]),
        confirmLabel: t(`system.power.${action}`),
        cancelLabel: t("system.cancel"),
        closeLabel: t("system.close"),
        danger: true,
      });
      if (!yes) return;
      await send(action);
      toast({ tone: "info", text: t(DONE[action]) });
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      busy = false;
    }
  }
</script>

<Card title={t("system.power.title")}>
  <ul>
    {#each ACTIONS as action (action)}
      <li>
        <Button disabled={busy || !!reason || (action !== "restart" && !host)} onclick={() => run(action)}>{t(`system.power.${action}`)}</Button>
        <span>{t(`system.power.${action}About`)}</span>
      </li>
    {/each}
  </ul>
  {#if reason}<p>{reason}</p>{:else if !host}<p>{t("system.power.notHere")}</p>{/if}
</Card>

<style>
  ul {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--space-1);
  }

  span {
    color: var(--color-ink-muted);
  }
</style>
