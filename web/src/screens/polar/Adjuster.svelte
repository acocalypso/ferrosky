<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The motorized adjuster below the setup: configuration, connection and hand moves. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, Segmented, Switch } from "$ui";
  import { actions, blocked } from "../guiding/act.svelte";
  import {
    AXES,
    isMoving,
    moveStep,
    moveSteps,
    nameOf,
    optionOf,
    reasonText,
    signed,
    stateText,
    type Adjuster,
    type Axis,
    type Settings,
  } from "./adjuster";
  import AdjusterSettings from "./AdjusterSettings.svelte";
  import AdjusterSetup from "./AdjusterSetup.svelte";

  interface Props {
    dto: Adjuster;
    /** Loads the state again after a command. */
    onchanged: () => Promise<void>;
    /** Why the axes have to stay where they are, such as a running sequence. */
    busy?: string | undefined;
  }
  let { dto, onchanged, busy }: Props = $props();

  const act = actions();
  let form = $state(false);
  let chosen = $state<number | null>(null);

  const KEYS = ["save", "connect", "disconnect", "move", "home", "keep", "calibrate"];
  const working = $derived(KEYS.some((key) => act.busy(key)));
  const occupied = $derived(working || dto.operation != null ? t("polar.adjuster.blocked") : undefined);
  const idle = $derived(blocked() ?? busy ?? occupied);
  /** Changing the configuration needs admin access. */
  const admin = $derived(
    session.phase !== "online"
      ? t("guiding.blocked.offline")
      : session.can("admin")
        ? undefined
        : t("polar.knobs.needAdmin"),
  );
  const saving = $derived(admin ?? occupied);
  const moving = $derived(isMoving(dto) || act.busy("move") || act.busy("home") || act.busy("calibrate"));
  const external = $derived(dto.kind === "external");
  const can = $derived(external ? undefined : dto.capabilities);
  const step = $derived(moveStep(chosen, can?.maxMoveArcmin ?? 0));
  const home = $derived(Boolean(dto.status?.home));
  const position = $derived(dto.status?.position);

  /** Run one command; the state is loaded again whatever came of it. */
  const command = async (key: string, request: () => Promise<unknown>) => {
    const ok = await act.run(key, request);
    await onchanged();
    return ok;
  };
  const job = async (key: string, start: () => Promise<Schemas["Job"]>) => {
    await act.job(key, start);
    await onchanged();
  };

  const connect = () => job("connect", () => unwrap(api.POST("/polar-alignment/adjuster/connect")));
  const disconnect = () => command("disconnect", () => unwrap(api.POST("/polar-alignment/adjuster/disconnect")));
  const stop = () => command("stop", () => unwrap(api.POST("/polar-alignment/adjuster/stop")));
  const keep = () => command("keep", () => unwrap(api.POST("/polar-alignment/adjuster/home")));
  const goHome = () => job("home", () => unwrap(api.POST("/polar-alignment/adjuster/home/go")));
  const calibrate = (axis?: Axis) =>
    job("calibrate", () =>
      unwrap(api.POST("/polar-alignment/adjuster/calibrate", { body: axis ? { axis } : {} })),
    );
  const move = (axis: Axis, arcmin: number) =>
    job("move", () => unwrap(api.POST("/polar-alignment/adjuster/move", { body: { axis, arcmin } })));
  const configure = (body: Schemas["PolarAdjusterConfigRequest"]) =>
    command("save", () => unwrap(api.PUT("/polar-alignment/adjuster", { body })));
  const save = async (body: Schemas["PolarAdjusterConfigRequest"], thenConnect: boolean) => {
    if (!(await configure(body))) return;
    form = false;
    if (thenConnect) await connect();
  };
  const current = () => ({ kind: dto.kind, address: dto.address });
  const saveSettings = (settings: Settings, confirmMoveCap: boolean) =>
    configure({ ...current(), settings, confirmMoveCap });

  const ARROWS = {
    azimuth: ["chevron-left", "chevron-right"],
    altitude: ["chevron-down", "chevron-up"],
  } as const;
</script>

<Card title={t("polar.adjuster.title")}>
  {#if form}
    <AdjusterSetup
      {dto}
      reason={saving ?? (dto.connected && !external ? t("polar.adjuster.changeBlocked") : undefined)}
      busy={act.busy("save")}
      onsave={save}
      oncancel={() => (form = false)}
    />
  {:else if dto.kind === "none"}
    <p>{t("polar.adjuster.intro")}</p>
    <div class="row">
      <Button explain disabledReason={admin} onclick={() => (form = true)}>{t("polar.adjuster.setUp")}</Button>
    </div>
  {:else}
    <p class="state" role="status">
      {t("polar.adjuster.state", { name: nameOf(optionOf(dto, dto.kind)), state: stateText(dto) })}
    </p>
    {#if external}<p>{t("polar.adjuster.external.hint")}</p>{/if}
    {#if dto.lastError}
      <p class="banner danger" role="alert">
        {reasonText(dto.lastError.reason, dto.lastError.reasonArgs, dto.lastError.detail)}
      </p>
    {/if}
    {#if dto.identity?.warning}
      <p class="banner" lang="en">{dto.identity.warning}</p>
    {/if}
    {#if idle}<p class="why">{idle}</p>{/if}
    <div class="row">
      {#if dto.connected}
        <!-- Never blocked by what the axes do. -->
        {#if moving}
          <Button variant="danger" icon="stop" busy={act.busy("stop")} disabledReason={blocked()} onclick={stop}>
            {t("polar.adjuster.stop")}
          </Button>
        {/if}
        {#if !external}
          <Button disabledReason={idle} busy={act.busy("disconnect")} onclick={disconnect}>
            {t("polar.adjuster.disconnect")}
          </Button>
        {/if}
      {:else if !external}
        <Button
          variant="primary"
          disabledReason={idle}
          busy={act.busy("connect") || dto.operation === "connect"}
          onclick={connect}
        >
          {t("polar.adjuster.connect")}
        </Button>
      {/if}
      <Button
        explain
        disabledReason={admin ?? (dto.connected && !external ? t("polar.adjuster.changeBlocked") : occupied)}
        onclick={() => (form = true)}
      >
        {t("polar.adjuster.change")}
      </Button>
    </div>
    <Switch
      label={t("polar.adjuster.automatic")}
      disabledReason={saving}
      bind:checked={() => dto.automatic, (automatic) => void configure({ ...current(), automatic })}
    />
    {#each dto.gearRatioMissing ?? [] as axis (axis)}
      <div class="banner warning">
        <p>{t("polar.adjuster.gearMissing", { axis: t(`polar.adjust.${axis}`) })}</p>
        {#if dto.connected}
          <div class="row">
            <Button disabledReason={idle} onclick={() => calibrate(axis)}>{t("polar.adjuster.gearMeasure")}</Button>
          </div>
        {/if}
      </div>
    {/each}
    {#if dto.connected && can}
      <h3>{t("polar.adjuster.hand")}</h3>
      <Segmented
        label={t("polar.adjuster.stepLength")}
        options={moveSteps(can.maxMoveArcmin).map((value) => ({ value: String(value), label: `${value}′` }))}
        value={String(step)}
        onchange={(value) => (chosen = Number(value))}
      />
      {#each AXES as axis (axis)}
        <div class="axis" role="group" aria-label={t(`polar.adjust.${axis}`)}>
          <span class="name">{t(`polar.adjust.${axis}`)}</span>
          {#if position}
            <span class="position tabular">
              {signed(axis === "azimuth" ? position.azimuthArcmin : position.altitudeArcmin, 1)}′
            </span>
          {/if}
          {#each [-1, 1] as sign, i (sign)}
            <Button
              block
              icon={ARROWS[axis][i]!}
              disabledReason={idle}
              aria-label="{t(`polar.adjust.${axis}`)} {signed(sign * step, 0)}′"
              onclick={() => move(axis, sign * step)}
            >
              {signed(sign * step, 0)}′
            </Button>
          {/each}
        </div>
      {/each}
      <p class="note">{t("polar.adjuster.direction")}</p>
      {#if can.home || can.calibration !== "none"}
        <div class="row">
          {#if can.home}
            <Button disabledReason={idle} onclick={keep}>{t("polar.adjuster.home.keep")}</Button>
            <Button disabledReason={idle ?? (home ? undefined : t("polar.adjuster.home.none"))} onclick={goHome}>
              {t("polar.adjuster.home.go")}
            </Button>
          {/if}
          {#if can.calibration && can.calibration !== "none"}
            <Button disabledReason={idle} onclick={() => calibrate()}>
              {can.calibration === "axes" ? t("polar.adjuster.calibrate") : t("polar.adjuster.gearMeasure")}
            </Button>
          {/if}
        </div>
      {/if}
      {#if can.home && !home}<p class="note">{t("polar.adjuster.home.none")}</p>{/if}
      {#if can.calibration && can.calibration !== "none"}
        <p class="note">{t("polar.adjuster.calibrateNeeds")}</p>
      {/if}
    {/if}
    {#if dto.settings}
      {#key dto.kind}
        <AdjusterSettings {dto} settings={dto.settings} reason={saving} busy={act.busy("save")} onsave={saveSettings} />
      {/key}
    {/if}
  {/if}
</Card>

<style>
  p {
    overflow-wrap: anywhere;
  }

  .state {
    font-weight: var(--weight-strong);
  }

  .why {
    color: var(--color-warning);
  }

  .note {
    color: var(--color-ink-muted);
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
  }

  .row :global(.fs-btn) {
    min-height: var(--control-height);
  }

  .banner {
    padding: var(--space-2);
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: var(--radius-control);
  }

  .banner.danger {
    border-color: var(--color-danger);
    color: var(--color-danger);
  }

  .banner.warning {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    border-color: var(--color-warning);
  }

  .axis {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--space-2);
    max-width: 24rem;
  }

  .name {
    font-weight: var(--weight-strong);
  }

  .position {
    justify-self: end;
  }

  .axis :global(.fs-btn) {
    min-height: 56px;
  }
</style>
