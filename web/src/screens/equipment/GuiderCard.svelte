<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Badge, Card, Stat } from "$ui";
  import { alertTexts } from "../guiding/texts";
  import DeviceSettings from "./DeviceSettings.svelte";

  let { state: guider }: { state: Schemas["GuiderStateDto"] } = $props();

  const failure = $derived.by(() => {
    if (!guider.lastError) return null;
    const alert = guider.lastAlert;
    if (alert?.title === guider.lastError) return { ...alertTexts(alert).title, detail: "" };
    return { text: t("guiding.failed"), english: false, detail: guider.lastError };
  });
</script>

<Card title={t("equipment.kind.guider")}>
  <p class="name">{guider.source ? t(`equipment.guider.${guider.source}`) : ""} {guider.cameraName ?? ""}</p>
  <p>
    <Badge label={t(`equipment.guiderState.${guider.state}`)} tone={guider.state === "lostLock" || guider.state === "failed" ? "danger" : "neutral"} />
  </p>
  <Stat label={t("equipment.rms")} value={guider.rms ? formatNumber(guider.rms.totalArcsec, 2) : null} unit="″" missingText={t("equipment.noValue")} />
  {#if failure}
    <p><span lang={failure.english ? "en" : undefined}>{failure.text}</span>{#if failure.detail} <small lang="en">{failure.detail}</small>{/if}</p>
  {/if}
  <p><a href="#/guiding">{t("equipment.openGuiding")}</a></p>
  <DeviceSettings kind="guider" />
</Card>

<style>
  .name {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }
  a {
    display: inline-flex;
    align-items: center;
    min-height: var(--hit-min);
  }
</style>
