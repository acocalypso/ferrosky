<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Open operator prompts: the daemon's list, so they survive a reload and other clients. */
  import { api, ApiProblem, unwrap, type Schemas } from "$core/api";
  import { formatNumber, formatTime } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { permissionLines } from "$core/permissions";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Dialog } from "$ui";

  type Prompt = Schemas["PromptDto"];

  const prompts = resource((signal) => unwrap(api.GET("/prompts", { signal })), {
    topics: ["prompt.opened", "prompt.closed"],
  });
  let later = $state<string[]>([]);
  let answering = $state<number | null>(null);
  let failure = $state.raw<{ id: string; error: unknown } | null>(null);

  const open = $derived((prompts.data ?? []).filter((p) => p.state === "open"));
  const current = $derived(open.find((p) => !later.includes(p.id)));
  const hidden = $derived(open.length > 0 && !current);
  const plugin = $derived(current?.plugin ?? undefined);
  // Granting permissions to a plugin is a decision of the owner, like installing it.
  const blocked = $derived(
    session.can(plugin ? "admin" : "control") ? undefined : t(plugin ? "shell.prompt.needsAdmin" : "shell.prompt.readOnly"),
  );
  /** Filter and camera angle that somebody changes by hand. */
  const manual = $derived(current ? manualText(current) : undefined);
  const title = $derived.by(() => {
    if (!plugin) return manual?.title ?? current?.title ?? "";
    const { name, version, updateFrom } = plugin;
    return updateFrom
      ? t("shell.prompt.updatePlugin", { name, version, old: updateFrom })
      : t("shell.prompt.installPlugin", { name, version });
  });

  function manualText({ filter, rotation }: Prompt): { title: string; text: string } | undefined {
    if (filter) return { title: t("shell.prompt.filterTitle"), text: t("shell.prompt.filter", { filter }) };
    if (!rotation) return undefined;
    const values = { turn: formatNumber(Math.abs(rotation.turnDeg), 1), target: formatNumber(rotation.targetDeg, 1) };
    return {
      title: t("shell.prompt.rotatorTitle"),
      text: t(rotation.turnDeg < 0 ? "shell.prompt.rotatorLeft" : "shell.prompt.rotatorRight", values),
    };
  }

  /** The daemon's fixed English labels in the language of the user. */
  function optionText(prompt: Prompt, index: number): string {
    if (manualText(prompt)) return t(index === 0 ? "shell.prompt.done" : "shell.prompt.cancel");
    if (prompt.plugin && index === 0) return t(prompt.plugin.updateFrom ? "shell.prompt.update" : "shell.prompt.install");
    if (prompt.plugin && index === 1) return t("shell.prompt.cancel");
    return prompt.options[index] ?? "";
  }

  async function answer(prompt: Prompt, option: number) {
    if (answering !== null) return;
    answering = option;
    failure = null;
    try {
      await unwrap(api.POST("/prompts/{id}/answer", { params: { path: { id: prompt.id } }, body: { option } }));
      await prompts.reload();
    } catch (error) {
      // 404: somebody else answered or it expired; the reload removes it.
      if (error instanceof ApiProblem && error.status === 404) await prompts.reload();
      else failure = { id: prompt.id, error };
    } finally {
      answering = null;
    }
  }
</script>

{#if hidden}
  <div class="pending">
    <Button variant="primary" icon="alert" onclick={() => (later = [])}>
      {t("shell.prompt.waiting", { count: open.length })}
    </Button>
  </div>
{/if}

<!-- One dialog per prompt: closing one must not leave the next one closed. -->
{#key current?.id}
<Dialog
  open={current !== undefined}
  {title}
  closeLabel={t("shell.prompt.later")}
  onclose={() => current && later.push(current.id)}
>
  {#if current}
    {#if plugin}
      <p>{t(`shell.prompt.trust.${plugin.trust}`)}</p>
      <div>
        <p>{t("core.plugin.may")}</p>
        <ul>
          {#each permissionLines(plugin.scope, plugin.permissions) as line (line)}<li>{line}</li>{/each}
        </ul>
      </div>
    {:else}
      <p class="message">{manual?.text ?? current.message}</p>
    {/if}
    {#if current.expiresAt && current.defaultOption != null}
      <p>
        {t("shell.prompt.expires", {
          time: formatTime(current.expiresAt),
          option: optionText(current, current.defaultOption),
        })}
      </p>
    {/if}
    <div class="options">
      {#each current.options as _, index (index)}
        <Button
          block
          variant={index === (plugin || manual ? 0 : current.defaultOption) ? "primary" : "secondary"}
          busy={answering === index}
          disabledReason={blocked}
          onclick={() => void answer(current, index)}>{optionText(current, index)}</Button
        >
      {/each}
    </div>
    {#if failure?.id === current.id}<p role="alert">{problemText(failure.error)}</p>{/if}
  {/if}
</Dialog>
{/key}

<style>
  .message {
    white-space: pre-line;
  }

  ul {
    margin: var(--space-1) 0 0;
    padding-inline-start: var(--space-4);
    overflow-wrap: anywhere;
  }

  .options {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .pending {
    padding: var(--space-2) var(--space-3) 0;
  }
</style>
