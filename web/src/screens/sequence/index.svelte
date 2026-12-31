<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Sequence: the running view, the tree, the library, the night plan and the night reports. */
  import { t } from "$core/i18n.svelte";
  import { navigate, route } from "$core/router.svelte";
  import { Segmented } from "$ui";
  import ItemDialog from "./ItemDialog.svelte";
  import Library from "./Library.svelte";
  import { createLive } from "./live.svelte";
  import Night from "./Night.svelte";
  import Reports from "./Reports.svelte";
  import ResumeOffer from "./ResumeOffer.svelte";
  import Run from "./Run.svelte";
  import Tree from "./Tree.svelte";

  const live = createLive();

  const wideQuery = window.matchMedia?.("(min-width: 1000px)");
  let wide = $state(wideQuery?.matches ?? false);
  $effect(() => {
    const change = () => (wide = wideQuery?.matches ?? false);
    wideQuery?.addEventListener("change", change);
    return () => wideQuery?.removeEventListener("change", change);
  });

  const VIEWS = ["run", "tree", "library", "night", "reports"] as const;
  type View = (typeof VIEWS)[number];
  const view = $derived.by((): View => {
    const wanted = VIEWS.find((v) => v === route.segments[1]) ?? "run";
    return wide && wanted === "tree" ? "run" : wanted;
  });

  const empty = $derived(!live.running && live.definition.data?.tree.order.length === 1);

  let focus = $state<string | null>(null);
  let open = $state<string | null>(null);

  const go = (next: string) => navigate(next === "run" ? "/sequence" : `/sequence/${next}`);

  function show(id: string): void {
    focus = null;
    if (!wide) go("tree");
    // A new value each time, so that the same item can be shown again.
    queueMicrotask(() => (focus = id));
  }
</script>

<div class="sequence">
  <div class="modes">
    <Segmented
      hideLabel
      label={t("sequence.view")}
      value={view}
      options={VIEWS.filter((v) => !wide || v !== "tree").map((v) => ({ value: v, label: t(`sequence.tab.${v}`) }))}
      onchange={go}
    />
  </div>
  <ResumeOffer displayNames={live.displayNames} />
  {#if view === "library"}
    <Library {live} onloaded={() => go("run")} />
  {:else if view === "night"}
    <Night {live} onloaded={() => go("run")} />
  {:else if view === "reports"}
    <Reports />
  {:else if wide}
    <div class={["columns", empty && "single"]}>
      <div class="column"><Run {live} onshow={show} onlibrary={() => go("library")} /></div>
      {#if !empty}<Tree {live} {focus} onopen={(id) => (open = id)} />{/if}
    </div>
  {:else if view === "tree"}
    <Tree {live} {focus} onopen={(id) => (open = id)} />
  {:else}
    <Run {live} onshow={show} onlibrary={() => go("library")} />
  {/if}
</div>

{#if open}
  <ItemDialog {live} id={open} onclose={() => (open = null)} />
{/if}

<style>
  .sequence,
  .column {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    min-width: 0;
  }

  .modes {
    width: min(100%, 42rem);
  }

  .columns.single {
    grid-template-columns: minmax(0, 1fr);
  }

  .columns {
    display: grid;
    grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
    gap: var(--space-section);
    align-items: start;
  }
</style>
