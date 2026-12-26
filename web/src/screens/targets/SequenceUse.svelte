<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Give a target container of the loaded sequence this target. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { Button, Select, confirm, toast } from "$ui";

  interface Props {
    name: string;
    raDeg: number;
    decDeg: number;
    disabledReason: string | undefined;
  }
  let { name, raDeg, decDeg, disabledReason }: Props = $props();

  let containers = $state.raw<{ id: string; label: string }[]>([]);
  let container = $state("");
  let assigning = $state(false);

  function targetNodes(node: Schemas["Node"], out: { id: string; label: string }[] = []) {
    if (node.kind === "container.deepSkyObject" && node.id) {
      const label = node.params?.["name"];
      out.push({ id: node.id, label: typeof label === "string" && label ? label : t("targets.sequence.unnamed", { n: out.length + 1 }) });
    }
    for (const child of node.items ?? []) targetNodes(child, out);
    return out;
  }

  async function assign(id: string) {
    assigning = true;
    try {
      await unwrap(
        api.PUT("/sequencer/target", {
          body: { nodeId: id, name: name.slice(0, 200), target: { raDeg, decDeg, epoch: "j2000" } },
        }),
      );
      toast({ tone: "success", text: t("targets.sequence.done") });
      containers = [];
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      assigning = false;
      container = "";
    }
  }

  async function use() {
    assigning = true;
    try {
      const nodes = targetNodes((await unwrap(api.GET("/sequencer/tree"))).root);
      if (nodes.length === 0) toast({ tone: "warning", text: t("targets.sequence.none") });
      else if (nodes.length > 1) containers = nodes;
      else {
        const only = nodes[0] as { id: string; label: string };
        const ok = await confirm({
          title: t("targets.sequence.question"),
          message: t("targets.sequence.detail", { name, container: only.label }),
          confirmLabel: t("targets.sequence.replace"),
          cancelLabel: t("targets.cancel"),
          closeLabel: t("targets.close"),
        });
        if (ok) await assign(only.id);
      }
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      assigning = false;
    }
  }
</script>

<Button icon="sequence" busy={assigning} {...disabledReason ? { disabledReason } : {}} onclick={() => void use()}>{t("targets.useSequence")}</Button>
{#if containers.length > 0}
  <div class="choose">
    <Select
      label={t("targets.sequence.choose")}
      bind:value={container}
      placeholder={t("targets.sequence.choose")}
      closeLabel={t("targets.close")}
      emptyText={t("targets.sequence.none")}
      options={containers.map((c) => ({ value: c.id, label: c.label }))}
      onchange={(id) => void assign(id)}
    />
  </div>
{/if}

<style>
  .choose {
    flex: 1 1 100%;
    min-width: 0;
  }
</style>
