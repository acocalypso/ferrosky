<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The two ways in from outside: this web interface and MCP for AI programs. */
  import { api, unwrap, type Schemas, type Scope } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Card, Select, Switch, confirm } from "$ui";
  import { blocked, done, fail } from "./common";
  import Load from "./Load.svelte";
  import { missingRoute } from "./logic";

  const SCOPES: Scope[] = ["read", "control", "admin"];

  const web = resource((signal) => unwrap(api.GET("/system/web", { signal })));
  const mcp = resource((signal) => unwrap(api.GET("/system/mcp", { signal })));
  let busy = $state(false);

  async function change(send: () => Promise<unknown>, reload: () => Promise<unknown>): Promise<void> {
    busy = true;
    try {
      await send();
      await reload();
      done(t("system.servers.saved"));
    } catch (error) {
      fail(error);
      await reload();
    } finally {
      busy = false;
    }
  }

  const ask = (title: string, message: string, confirmLabel: string) =>
    confirm({ title, message, confirmLabel, cancelLabel: t("system.cancel"), closeLabel: t("system.close"), danger: true });

  async function setWeb(body: Schemas["WebInterfaceRequest"]): Promise<void> {
    // Either answer can end the connection of this very page.
    const off = !body.enabled;
    const sure = await ask(
      t(off ? "system.servers.webOffTitle" : "system.servers.networkOffTitle"),
      t(off ? "system.servers.webOffBody" : "system.servers.networkOffBody"),
      t("system.servers.turnOff"),
    );
    if (!sure) return web.reload();
    await change(() => unwrap(api.PUT("/system/web", { body })), () => web.reload());
  }

  const setMcp = (body: Schemas["McpServerRequest"]) =>
    change(() => unwrap(api.PUT("/system/mcp", { body })), () => mcp.reload());
</script>

{#if !missingRoute(web.error)}
  <Card title={t("system.servers.web")} level={3}>
    <Load res={web}>
      {#snippet children(data)}
        <Switch
          label={t("system.servers.webSwitch")}
          checked={data.enabled}
          onLabel={t("system.servers.on")}
          offLabel={t("system.servers.off")}
          help={t("system.servers.webHelp")}
          disabledReason={blocked("admin")}
          {busy}
          onchange={(on) =>
            on
              ? change(() => unwrap(api.PUT("/system/web", { body: { enabled: true } })), () => web.reload())
              : setWeb({ enabled: false })}
        />
        {#if data.enabled && !data.networkAlways}
          <Switch
            label={t("system.servers.network")}
            checked={data.network}
            onLabel={t("system.servers.on")}
            offLabel={t("system.servers.off")}
            help={t("system.servers.networkHelp")}
            disabledReason={blocked("admin")}
            {busy}
            onchange={(on) =>
              on
                ? change(() => unwrap(api.PUT("/system/web", { body: { enabled: true, network: true } })), () => web.reload())
                : setWeb({ enabled: true, network: false })}
          />
        {/if}
      {/snippet}
    </Load>
  </Card>
{/if}

{#if !missingRoute(mcp.error) && mcp.data?.available !== false}
  <Card title={t("system.servers.mcp")} level={3}>
    <Load res={mcp}>
      {#snippet children(data)}
        <Switch
          label={t("system.servers.mcpSwitch")}
          checked={data.enabled}
          onLabel={t("system.servers.on")}
          offLabel={t("system.servers.off")}
          help={t("system.servers.mcpHelp")}
          disabledReason={blocked("admin")}
          {busy}
          onchange={(enabled) => setMcp({ enabled })}
        />
        {#if data.enabled}
          <Select
            label={t("system.servers.scope")}
            options={SCOPES.map((scope) => ({ value: scope, label: t(`system.servers.scope.${scope}`) }))}
            value={data.tokenlessScope}
            placeholder={t("system.servers.scope")}
            closeLabel={t("system.close")}
            emptyText=""
            help={t("system.servers.scopeHelp")}
            disabledReason={blocked("admin")}
            onchange={(scope) => setMcp({ tokenlessScope: scope as Scope })}
          />
        {/if}
      {/snippet}
    </Load>
  </Card>
{/if}
