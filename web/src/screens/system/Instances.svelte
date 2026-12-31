<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Further instances on the daemon's computer: create, start, stop and open them. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { openInstance } from "$core/handover";
  import { deviceName } from "$core/native";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Card, confirm, TextInput, type Tone } from "$ui";
  import { blocked, done, fail } from "./common";
  import Group from "./Group.svelte";
  import InstanceDevices from "./InstanceDevices.svelte";
  import { unlessBusy } from "./interrupt";
  import Load from "./Load.svelte";

  type Instance = Schemas["LocalInstanceDto"];
  const TONES: Record<Instance["state"], Tone> = {
    stopped: "neutral",
    starting: "info",
    running: "success",
    stopping: "info",
    failed: "danger",
  };

  const list = resource((signal) => unwrap(api.GET("/system/instances", { signal })));
  // The daemon sends no events about the others.
  $effect(() => {
    const timer = setInterval(() => {
      if (document.hidden) return;
      if (!list.loading) void list.reload();
      if (!rigs.loading) void rigs.reload();
    }, 2000);
    return () => clearInterval(timer);
  });

  // An older daemon does not know the devices of the others.
  const rigs = resource(async (signal) => {
    try {
      return (await unwrap(api.GET("/system/instance-devices", { signal }))).instances;
    } catch {
      return [];
    }
  });
  let opened = $state<string | null>(null);

  let working = $state<string | null>(null);
  let name = $state("");
  const reason = $derived(blocked("admin"));

  async function act(what: string, work: () => Promise<unknown>): Promise<boolean> {
    working = what;
    try {
      await work();
      return true;
    } catch (error) {
      fail(error);
      return false;
    } finally {
      working = null;
      void list.reload();
    }
  }

  async function create(event: SubmitEvent) {
    event.preventDefault();
    const wanted = name.trim().toLowerCase();
    if (!wanted || working) return;
    if (await act("create", () => unwrap(api.POST("/system/instances", { body: { name: wanted } })))) {
      name = "";
      done(t("system.inst.created", { name: wanted }));
    }
  }

  const at = (instance: Instance) => ({ path: { name: instance.name } });

  const open = (instance: Instance, page = "") =>
    act(`open ${instance.name}${page}`, async () => {
      const body = { clientName: deviceName() };
      openInstance(await unwrap(api.POST("/system/instances/{name}/access", { params: at(instance), body })), page);
    });
  const start = (instance: Instance) =>
    act(`start ${instance.name}`, () => unwrap(api.POST("/system/instances/{name}/start", { params: at(instance) })));
  const stop = (instance: Instance) =>
    act(`stop ${instance.name}`, () =>
      unlessBusy((force) =>
        unwrap(api.POST("/system/instances/{name}/stop", { params: { ...at(instance), query: { force } } })),
      ),
    );
  async function remove(instance: Instance) {
    const yes = await confirm({
      title: t("system.inst.removeAsk", { name: instance.name }),
      message: t("system.inst.removeText"),
      confirmLabel: t("system.inst.remove", { name: instance.name }),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (!yes) return;
    await act(`remove ${instance.name}`, () =>
      unlessBusy((force) =>
        unwrap(api.DELETE("/system/instances/{name}", { params: { ...at(instance), query: { force } } })),
      ),
    );
  }
</script>

<div class="page">
  <Load res={list}>
    {#snippet children(data)}
      <Card title={t("system.inst.title")} level={3}>
        <p class="muted">{t(data.supported ? "system.inst.intro" : "system.inst.unsupported")}</p>
        <ul>
          {#each data.instances as instance (instance.name)}
            {const down = $derived(instance.state === "stopped" || instance.state === "failed")}
            <li>
              <div class="head">
                <strong>{instance.name}</strong>
                <Badge label={t(`system.inst.state.${instance.state}`)} tone={TONES[instance.state]} />
                {#if instance.busy}<Badge label={t("system.inst.busy")} tone="attention" />{/if}
                {#if instance.current}<Badge label={t("system.inst.here")} />{/if}
                {#if instance.main}<Badge label={t("system.inst.main")} />{/if}
                {#if instance.port}<span class="muted">{t("system.inst.port", { port: String(instance.port) })}</span>{/if}
              </div>
              {#if instance.error}<p class="error">{t("system.inst.error", { error: instance.error })}</p>{/if}
              {#if !instance.managed && !instance.main}<p class="muted">{t("system.inst.foreign")}</p>{/if}
              {const rig = $derived(rigs.data?.find((it) => it.instance === instance.name))}
              <InstanceDevices {instance} {rig} open={opened === instance.name} {reason} onchange={() => void rigs.reload()} />
              <div class="actions">
                {#if rig?.known}
                  <Button aria-expanded={opened === instance.name} aria-label={t("system.inst.devices", { name: instance.name })} onclick={() => (opened = opened === instance.name ? null : instance.name)}>{t("system.inst.short.devices")}</Button>
                {/if}
                {#if opened === instance.name && (instance.current || instance.state === "running")}
                  <Button busy={working === `open ${instance.name}equipment`} disabledReason={instance.current ? undefined : reason} aria-label={t("system.inst.openDevicesNamed", { name: instance.name })} onclick={() => (instance.current ? (location.hash = "#/equipment") : void open(instance, "equipment"))}>{t("system.inst.openDevices")}</Button>
                {/if}
                {#if !instance.current && instance.state === "running"}
                  <Button busy={working === `open ${instance.name}`} disabledReason={reason} aria-label={t("system.inst.open", { name: instance.name })} onclick={() => void open(instance)}>{t("system.inst.short.open")}</Button>
                {/if}
                {#if instance.managed}
                  {#if down}
                    <Button busy={working === `start ${instance.name}`} disabledReason={reason} aria-label={t("system.inst.start", { name: instance.name })} onclick={() => void start(instance)}>{t("system.inst.short.start")}</Button>
                  {:else}
                    <Button busy={working === `stop ${instance.name}`} disabledReason={reason} aria-label={t("system.inst.stop", { name: instance.name })} onclick={() => void stop(instance)}>{t("system.inst.short.stop")}</Button>
                  {/if}
                  <Button variant="ghost" busy={working === `remove ${instance.name}`} disabledReason={reason} aria-label={t("system.inst.remove", { name: instance.name })} onclick={() => void remove(instance)}>{t("system.inst.short.remove")}</Button>
                {/if}
              </div>
            </li>
          {/each}
        </ul>
        {#if data.supported}
          <form onsubmit={create}>
            <TextInput label={t("system.inst.name")} help={t("system.inst.nameHelp")} bind:value={name} name="instance" autocomplete="off" maxlength={32} />
            <div class="actions">
              <Button type="submit" variant="primary" busy={working === "create"} disabledReason={reason ?? (name.trim() ? undefined : t("system.group.nameFirst"))}>{t("system.inst.create")}</Button>
            </div>
          </form>
        {/if}
      </Card>
      {#if data.supported}<Group instances={data.instances} onchange={() => void list.reload()} />{/if}
    {/snippet}
  </Load>
</div>

<style>
  .page {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 24rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  ul {
    list-style: none;
    display: flex;
    flex-direction: column;
  }

  li {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    padding: var(--space-3) 0;
    border-top: var(--stroke-line) solid var(--color-line-subtle);
  }

  .head,
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
    overflow-wrap: anywhere;
  }

  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding-top: var(--space-3);
    border-top: var(--stroke-line) solid var(--color-line-subtle);
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .error {
    color: var(--color-danger);
    overflow-wrap: anywhere;
  }
</style>
