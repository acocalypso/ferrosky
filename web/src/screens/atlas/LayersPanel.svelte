<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* What the map shows, and where the data come from. */
  import type { Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { Segmented, Select, Switch } from "$ui";
  import Facets from "./Facets.svelte";
  import LimitSlider from "./LimitSlider.svelte";
  import type { Facet } from "./logic";
  import type { AtlasSettings } from "./settings.svelte";
  import SurveyData from "./SurveyData.svelte";

  interface Props {
    settings: AtlasSettings;
    types: readonly Facet[];
    sources: readonly Facet[];
    starGroups: readonly Facet[];
    surveys: readonly Schemas["SurveySource"][];
    survey: Schemas["SurveySource"] | undefined;
    landscapes: readonly string[];
    /** Line figures are installed on the daemon. */
    hasLines: boolean;
    hasHorizon: boolean;
    credits: readonly string[];
    /** Newest elements in the comet table, once loaded. */
    cometDate: string | null;
    onsurvey: (id: string) => void;
  }
  let { settings, types, sources, starGroups, surveys, survey, landscapes, hasLines, hasHorizon, credits, cometDate, onsurvey }: Props = $props();

  const lines = ["azimuthalGrid", "grid", "meridian", "ecliptic", "cardinals", "atmosphere", "milkyWay", "labels", "hideBelowHorizon"] as const;
  const objects = ["deepSkyObjects", "solarSystem", "comets"] as const;
  const landscapeOptions = $derived([
    ...(landscapes.includes("touchnstars") ? [{ value: "touchnstars", label: t("atlas.landscape.meadow") }] : []),
    ...(landscapes.includes("custom") ? [{ value: "custom", label: t("atlas.landscape.custom") }] : []),
    ...(hasHorizon ? [{ value: "site", label: t("atlas.landscape.site") }] : []),
    { value: "plain", label: t("atlas.landscape.plain") },
  ]);
</script>

<div class="layers">
  <section>
    <h3>{t("atlas.layers.display")}</h3>
    <Segmented
      label={t("atlas.layers.view")}
      options={[{ value: "horizontal", label: t("atlas.layers.horizontal") }, { value: "equatorial", label: t("atlas.layers.equatorial") }]}
      value={settings.horizontal ? "horizontal" : "equatorial"}
      onchange={(value) => (settings.horizontal = value === "horizontal")}
    />
    <Switch
      label={t("atlas.layer.constellations")}
      checked={settings.constellations && hasLines}
      {...hasLines ? {} : { disabledReason: t("atlas.noLines") }}
      onchange={(on) => (settings.constellations = on)}
    />
    {#each lines as key (key)}<Switch label={t(`atlas.layer.${key}`)} bind:checked={settings[key]} />{/each}
  </section>
  <section>
    <h3>{t("atlas.layers.objects")}</h3>
    {#each objects as key (key)}<Switch label={t(`atlas.layer.${key}`)} bind:checked={settings[key]} />{/each}
    {#if settings.comets}
      <p class="note">{t("atlas.comets.help")}{cometDate ? ` ${t("atlas.comets.date", { date: cometDate })}` : ""}</p>
    {/if}
    <LimitSlider label={t("atlas.limit.stars")} bind:value={settings.starLimit} max={6.5} start={6} />
    <LimitSlider label={t("atlas.limit.galaxies")} bind:value={settings.galaxyLimit} max={18} start={12} />
    <LimitSlider label={t("atlas.limit.deepSky")} bind:value={settings.deepSkyLimit} max={18} start={12} />
    <details>
      <summary>{t("atlas.filter")}</summary>
      <p class="note">{t("atlas.filter.help")}</p>
      <Facets label={t("atlas.filter.types")} facets={types} bind:chosen={settings.types} />
      <Facets label={t("atlas.filter.sources")} facets={sources} bind:chosen={settings.sources} />
      <Facets label={t("atlas.filter.stars")} facets={starGroups} bind:chosen={settings.starGroups} />
    </details>
  </section>
  <section>
    <h3>{t("atlas.landscape")}</h3>
    <Select
      label={t("atlas.landscape")}
      placeholder=""
      closeLabel={t("targets.close")}
      emptyText=""
      options={landscapeOptions}
      value={landscapeOptions.some((o) => o.value === settings.landscape) ? settings.landscape : "plain"}
      onchange={(value) => (settings.landscape = value as AtlasSettings["landscape"])}
    />
  </section>
  <section>
    <h3>{t("targets.survey")}</h3>
    <Switch label={t("atlas.layer.skySurvey")} help={t("atlas.survey.help")} bind:checked={settings.skySurvey} />
    {#if survey}
      <Select
        label={t("targets.survey")}
        help={t("targets.survey.help")}
        placeholder=""
        closeLabel={t("targets.close")}
        emptyText=""
        options={surveys.map((s) => ({ value: s.id, label: s.name }))}
        value={survey.id}
        onchange={onsurvey}
      />
      <p class="note">
        {t("atlas.survey.credit", { credit: survey.attribution })}
        {#if survey.licenseUrl}<a href={survey.licenseUrl} target="_blank" rel="noopener noreferrer">{survey.license}</a>{/if}
      </p>
    {/if}
    <details>
      <summary>{t("atlas.data")}</summary>
      <SurveyData />
    </details>
  </section>
  <details>
    <summary>{t("targets.attribution")}</summary>
    {#each credits as credit (credit)}<p class="note">{credit}</p>{/each}
  </details>
</div>

<style>
  .layers,
  section {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }
  .layers {
    gap: var(--space-5);
  }
  .note {
    font-size: var(--text-caption);
    overflow-wrap: anywhere;
  }
</style>
