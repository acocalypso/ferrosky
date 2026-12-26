<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Offers to continue a sequence that a restart of the daemon interrupted. Shows nothing otherwise. */
  import { api, ApiProblem, unwrap } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, confirm, Icon, toast } from "$ui";
  import { kindName } from "./names";

  interface Props {
    displayNames?: ReadonlyMap<string, string>;
  }
  let { displayNames = new Map() }: Props = $props();

  // job.finished: an attempt to continue that failed leaves the offer with its reason.
  const resume = resource((signal) => unwrap(api.GET("/sequencer/resume", { signal })), {
    topics: ["sequence.state", "job.finished"],
  });
  const offer = $derived(resume.data?.offer);
  const item = $derived.by(() => {
    const next = offer?.next;
    if (!next) return null;
    const name = kindName(next.kind, displayNames);
    if (!next.count || next.count < 2) return name;
    const n = Math.min(next.completed + 1, next.count);
    return t("sequence.resume.itemCount", { item: name, n, m: next.count });
  });
  const blocked = $derived(
    session.phase !== "online"
      ? t("sequence.offline")
      : !session.can("control")
        ? t("sequence.needsControl")
        : offer?.needsAdmin && !session.can("admin")
          ? t("sequence.resume.needsAdmin")
          : undefined,
  );
  let pending = $state(false);

  async function send(request: () => Promise<unknown>): Promise<void> {
    pending = true;
    try {
      await request();
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      await resume.reload();
      pending = false;
    }
  }

  async function proceed(): Promise<void> {
    const yes = await confirm({
      title: t("sequence.resume.confirm"),
      message: t(offer?.movesMount ? "sequence.resume.moves" : "sequence.resume.connects"),
      confirmLabel: t("sequence.resume.continue"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
    });
    if (yes) await send(() => unwrap(api.POST("/sequencer/resume")));
  }

  async function discard(): Promise<void> {
    const yes = await confirm({
      title: t("sequence.resume.discardTitle"),
      message: t("sequence.resume.discardMessage"),
      confirmLabel: t("sequence.resume.discard"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
      danger: true,
    });
    if (yes) await send(() => unwrap(api.DELETE("/sequencer/resume")));
  }
</script>

{#if offer}
  <Card title={t("sequence.resume.title")}>
    <p>
      {t("sequence.resume.progress", { time: formatDateTime(offer.savedAt), n: offer.done, m: offer.total })}
    </p>
    {#if item}
      <p>
        {offer.targetName
          ? t("sequence.resume.nextTarget", { item, target: offer.targetName })
          : t("sequence.resume.next", { item })}
      </p>
    {/if}
    {#if offer.earlierNight}
      <p class="note"><Icon name="alert" /> {t("sequence.resume.earlierNight")}</p>
    {/if}
    {#if offer.error}
      <p class="note error" role="alert">
        <Icon name="alert" />
        {problemText(ApiProblem.from(offer.error.status, offer.error))}
      </p>
    {/if}
    {#if offer.jobId}
      <p role="status">{t("sequence.resume.working")}</p>
      <div class="controls">
        <Button
          variant="danger"
          icon="stop"
          busy={pending}
          disabledReason={blocked}
          onclick={() => void send(() => unwrap(api.POST("/sequencer/stop")))}
        >
          {t("sequence.stop")}
        </Button>
      </div>
    {:else}
      <div class="controls">
        <Button
          variant="primary"
          icon="play"
          busy={pending}
          disabledReason={blocked}
          onclick={() => void proceed()}
        >
          {t("sequence.resume.continue")}
        </Button>
        <Button disabled={pending} disabledReason={blocked} onclick={() => void discard()}>
          {t("sequence.resume.discard")}
        </Button>
      </div>
    {/if}
  </Card>
{/if}

<style>
  .note {
    display: flex;
    gap: var(--space-2);
    align-items: flex-start;
  }

  .error {
    color: var(--color-danger);
  }

  .controls {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }
</style>
