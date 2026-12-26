<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* A Raspberry Pi without internet starts with a wrong clock, and with it every goto is wrong.
     This device knows the time; offer it once per connection. */
  import { ApiProblem, api, unwrap } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, Icon, IconButton, confirm, toast } from "$ui";
  import { clockSkew, skewText } from "./clock";

  const skew = resource(async (signal) => {
    const before = Date.now();
    const time = await unwrap(api.GET("/system/time", { signal }));
    return clockSkew(time.utc, before, Date.now());
  });
  let hidden = $state(false);
  let busy = $state(false);

  async function set(force = false): Promise<void> {
    busy = true;
    try {
      await unwrap(api.POST("/system/time/sync", { body: { source: "client", utc: new Date().toISOString(), force } }));
      toast({ tone: "success", text: t("shell.clockSet") });
      await skew.reload();
    } catch (error) {
      if (error instanceof ApiProblem && error.reason === "time-sync-busy" && !force) {
        const go = await confirm({
          title: t("system.time.busyTitle"),
          message: t("system.time.busy"),
          confirmLabel: t("system.time.force"),
          cancelLabel: t("system.cancel"),
          closeLabel: t("system.close"),
          danger: true,
        });
        if (go) return await set(true);
      } else toast({ tone: "danger", text: problemText(error) });
    } finally {
      busy = false;
    }
  }
</script>

{#if skew.data && !hidden}
  <div class="banner" role="status">
    <Icon name="alert" />
    <p>{t(skew.data > 0 ? "shell.clockAhead" : "shell.clockBehind", { time: skewText(skew.data, t) })}</p>
    <Button {busy} onclick={() => void set()}>{t("shell.clockTake")}</Button>
    <IconButton icon="close" variant="ghost" label={t("shell.dismiss")} onclick={() => (hidden = true)} />
  </div>
{/if}

<style>
  .banner {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    padding: var(--space-2) var(--space-3);
    background: var(--color-raised);
    border-bottom: var(--stroke-focus) dashed var(--color-warning);
  }

  p {
    flex: 1 1 14rem;
    min-width: 0;
  }
</style>
