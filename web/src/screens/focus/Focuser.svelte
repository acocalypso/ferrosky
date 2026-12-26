<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Position, temperature, manual moves and halt. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Button, Card, NumberInput, Segmented, Stat } from "$ui";
  import { actions, blocked } from "../guiding/act.svelte";

  type Focuser = Schemas["DeviceStateDto_FocuserCapabilitiesDto_FocuserStatusDto"];

  let { focuser, running }: { focuser: Focuser; running: boolean } = $props();

  const act = actions();
  let size = $state("100");
  let target = $state<number | null>(null);
  const status = $derived(focuser.status);
  const reason = $derived(blocked() ?? (running ? t("focus.blocked.running") : undefined));
  const moveReason = $derived(reason ?? (status?.moving ? t("focus.blocked.moving") : undefined));

  const move = (body: Schemas["FocuserMoveRequest"]) =>
    act.job("move", () => unwrap(api.POST("/devices/focuser/move", { body })));
  const halt = () => act.run("halt", () => unwrap(api.POST("/devices/focuser/halt")));
</script>

<Card title={t("focus.focuser.title")}>
  <div class="values" role="status">
    <Stat label={t("focus.focuser.position")} value={status ? String(status.position) : null} hint={status?.moving ? t("focus.focuser.moving") : undefined} />
    <Stat
      label={t("focus.focuser.temperature")}
      value={status?.temperatureC != null ? formatNumber(status.temperatureC, 1) : null}
      unit="°C"
    />
  </div>
  <Segmented
    label={t("focus.focuser.step")}
    bind:value={size}
    options={["10", "100", "500", "1000"].map((value) => ({ value, label: value }))}
  />
  <div class="row">
    <Button disabledReason={moveReason} onclick={() => move({ delta: -Number(size) })}>− {t("focus.focuser.in")}</Button>
    <Button disabledReason={moveReason} onclick={() => move({ delta: Number(size) })}>+ {t("focus.focuser.out")}</Button>
  </div>
  <div class="halt">
    <Button variant="danger" icon="stop" block busy={act.busy("halt")} disabledReason={blocked()} onclick={halt}>
      {t("focus.focuser.halt")}
    </Button>
  </div>
  {#if focuser.capabilities?.absolute}
    <div class="goto">
      <NumberInput
        label={t("focus.focuser.target")}
        bind:value={target}
        min={0}
        max={status?.maxStep}
        decimals={0}
        invalidText={t("focus.focuser.range", { max: status?.maxStep ?? 0 })}
      />
      <Button
        disabledReason={moveReason ?? (target === null ? t("focus.focuser.noTarget") : undefined)}
        onclick={() => move({ position: Math.round(target ?? 0) })}
      >
        {t("focus.focuser.go")}
      </Button>
    </div>
  {/if}
</Card>

<style>
  .values,
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-section);
    margin-bottom: var(--space-stack);
  }

  .row {
    gap: var(--space-inline);
    margin-top: var(--space-stack);
  }

  .row :global(.fs-btn) {
    flex: 1 1 6rem;
    min-height: 56px;
  }

  .halt {
    margin-bottom: var(--space-stack);
  }

  .goto {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: var(--space-inline);
  }

  .goto :global(.field) {
    flex: 1 1 8rem;
  }
</style>
