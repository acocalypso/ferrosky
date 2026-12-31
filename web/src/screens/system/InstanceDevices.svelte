<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The devices of one instance: a line that is always there, and the list to change them. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { Badge, Button, Select } from "$ui";
  import DeviceDialog from "../equipment/DeviceDialog.svelte";
  import { driverName, guiderSource, KINDS, pathOf, type Kind } from "../equipment/kinds";
  import { fail } from "./common";

  type Assigned = Schemas["AssignedDeviceDto"];
  interface Props {
    instance: Schemas["LocalInstanceDto"];
    rig: Schemas["DevicesOfInstanceDto"] | undefined;
    /** The list is open. */
    open: boolean;
    /** Why nothing can be changed for now. */
    reason: string | undefined;
    onchange: () => void;
  }
  let { instance, rig, open, reason, onchange }: Props = $props();

  const devices = $derived([...(rig?.devices ?? [])].sort((a, b) => KINDS.indexOf(a.kind) - KINDS.indexOf(b.kind)));
  const missing = $derived(KINDS.filter((kind) => !devices.some((device) => device.kind === kind)));
  const locked = $derived(
    reason ??
      (rig?.assignable
        ? undefined
        : t(instance.managed || instance.main ? "system.inst.devicesWait" : "system.inst.devicesForeign")),
  );
  const nameOf = (device: Assigned) => {
    const source = guiderSource(device.deviceId);
    return source ? t(`equipment.guider.${source}`) : (device.name ?? driverName(device.deviceId));
  };

  let choosing = $state<Kind | null>(null);
  async function assign(kind: Kind, deviceId: string | null) {
    choosing = null;
    try {
      await unwrap(
        api.PUT("/system/instances/{name}/devices/{kind}", {
          params: { path: { name: instance.name, kind: pathOf(kind) } },
          body: { deviceId },
        }),
      );
    } catch (error) {
      fail(error);
    }
    onchange();
  }
</script>

{#if rig && !rig.known}
  <p class="muted">{t("system.inst.devicesUnknown")}</p>
{:else if rig}
  {#if !open}
    <p class="muted">{devices.length > 0 ? devices.map((device) => `${t(`equipment.kind.${device.kind}`)}: ${nameOf(device)}`).join(", ") : t("system.inst.noDevices")}</p>
  {/if}
  {#each devices.filter((device) => device.sharedWith?.length) as device (device.kind)}
    <p class="conflict" role="status">{t("system.inst.shared", { device: nameOf(device), instances: (device.sharedWith ?? []).join(", ") })}</p>
  {/each}
  {#if open}
    <div class="list">
      {#if rig.profile}<p class="muted">{t("system.inst.profile", { profile: rig.profile })}</p>{/if}
      {#each devices as device (device.kind)}
        <div class="row">
          <span class="name"><small>{t(`equipment.kind.${device.kind}`)}</small>{nameOf(device)}</span>
          {#if device.connected}
            <Badge label={t("system.inst.connected")} tone="success" />
          {:else if !locked}
            <Button aria-label={t("system.inst.changeNamed", { kind: t(`equipment.kind.${device.kind}`), name: instance.name })} onclick={() => (choosing = device.kind)}>{t("system.inst.change")}</Button>
          {/if}
        </div>
      {:else}
        <p class="muted">{t("system.inst.noDevices")}</p>
      {/each}
      {#if locked}
        <p class="muted">{locked}</p>
      {:else}
        {#if devices.some((device) => device.connected)}<p class="muted">{t("system.inst.disconnectFirst")}</p>{/if}
        {#if missing.length > 0}
          <Select
            label={t("system.inst.addDevice")}
            value=""
            options={missing.map((kind) => ({ value: kind, label: t(`equipment.kind.${kind}`) }))}
            placeholder={t("profile.none")}
            closeLabel={t("system.close")}
            emptyText=""
            onchange={(kind) => (choosing = kind as Kind)}
          />
        {/if}
        <p class="muted">{t("system.inst.driversOwn")}</p>
      {/if}
    </div>
  {/if}
{/if}

{#if choosing}
  <DeviceDialog
    kind={choosing}
    title={t("system.inst.chooseFor", { kind: t(`equipment.kind.${choosing}`), name: instance.name })}
    chosen={devices.find((device) => device.kind === choosing)?.deviceId}
    onchoose={(id) => choosing && void assign(choosing, id)}
    onclose={() => (choosing = null)}
  />
{/if}

<style>
  p {
    overflow-wrap: anywhere;
  }

  .list {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2) var(--space-3);
  }

  .name {
    display: flex;
    flex: 1 1 12rem;
    flex-direction: column;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  small,
  .muted {
    color: var(--color-ink-muted);
  }

  .conflict {
    color: var(--color-warning);
  }
</style>
