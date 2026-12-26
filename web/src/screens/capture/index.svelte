<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Camera: take exposures and look at them; course of the night and live stack behind other views. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { route, navigate } from "$core/router.svelte";
  import { session } from "$core/session.svelte";
  import { Segmented } from "$ui";
  import PluginPanels from "../plugins/PluginPanels.svelte";
  import Camera from "./Camera.svelte";
  import LiveStack from "./LiveStack.svelte";
  import Night from "./Night.svelte";

  const sequence = resource((signal) => unwrap(api.GET("/sequencer/state", { signal })), {
    topics: ["sequence.state"],
    reduce: (data, event) => ({
      ...data,
      status: (event.data as unknown as Schemas["SequenceRunEvent"]).status,
    }),
  });
  const stacking = $derived(session.capabilities?.livestackAvailable === true);
  const view = $derived.by(() => {
    const wanted = route.segments[1];
    return wanted === "night" || (wanted === "stack" && stacking) ? wanted : "camera";
  });
</script>

<div class="capture">
  <div class="modes">
    <Segmented
      hideLabel
      label={t("capture.view")}
      value={view}
      options={[
        { value: "camera", label: t("capture.view.camera") },
        { value: "night", label: t("capture.view.night") },
        ...(stacking ? [{ value: "stack", label: t("capture.view.stack") }] : []),
      ]}
      onchange={(next) => navigate(next === "camera" ? "/capture" : `/capture/${next}`)}
    />
  </div>
  <div class="stage">
    <div class="view">
      {#if view === "stack"}
        <LiveStack />
      {:else if view === "night"}
        <Night />
      {:else}
        <Camera sequenceRunning={sequence.data?.status === "running"} />
      {/if}
    </div>
    <PluginPanels placement="imagingSide" />
  </div>
</div>

<style>
  .capture {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }

  /* Panels of plugins: below the image, beside it where the window is wide. */
  .stage {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    align-items: start;
  }

  .view {
    min-width: 0;
  }

  @media (min-width: 75rem) {
    .stage:has(> :global(.plugin-panels)) {
      grid-template-columns: minmax(0, 1fr) 20rem;
    }
  }

  .modes {
    width: min(100%, 32rem);
  }
</style>
