<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The group of several cameras on one mount: who leads, who takes part and by which rules. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, Card, confirm, NumberInput, Segmented, Select, Switch, TextInput } from "$ui";
  import { blocked, done, fail } from "./common";
  import { unlessBusy } from "./interrupt";
  import Load from "./Load.svelte";

  let { instances, onchange }: { instances: readonly Schemas["LocalInstanceDto"][]; onchange: () => void } = $props();

  type Setup = Schemas["GroupSetupDto"];
  type Rules = Schemas["GroupRulesDto"];
  interface Draft {
    name: string;
    leader: string;
    members: Record<string, boolean>;
    remote: string[];
    rules: Rules;
  }

  const setup = resource((signal) => unwrap(api.GET("/system/group", { signal })));
  const live = resource((signal) => unwrap(api.GET("/coordination", { signal })), { topics: ["coord.peer"] });

  const reason = $derived(blocked("admin"));
  const own = $derived(instances.find((i) => i.current)?.name ?? "");
  const usable = $derived(instances.filter((i) => i.main || i.managed));
  /** A group on this computer the current instance is not in. */
  const other = $derived(usable.find((i) => i.group && i.role === "leader"));
  const peers = $derived((live.data?.peers ?? []).filter((p) => p.role === "follower"));

  // Filled from the daemon until the user changes something.
  let edited = $state.raw<Draft | null>(null);
  const draft = $derived.by((): Draft => {
    if (edited) return edited;
    const data = setup.data;
    const grouped = data !== undefined && data.role !== "standalone";
    const group = grouped ? data.name : undefined;
    return {
      name: group ?? "obs",
      leader: (grouped ? usable.find((i) => i.group === group && i.role === "leader")?.name : undefined) ?? own,
      members: Object.fromEntries(usable.map((i) => [i.name, grouped ? i.group === group : true])),
      remote: (data?.followers ?? []).filter((f) => f.remote).map((f) => f.name),
      rules: data?.rules ?? { maxWaitS: 600, onLeaderLost: "continue", followTarget: false, followGroupSequence: false },
    };
  });
  const edit = (change: Partial<Draft>) => (edited = { ...draft, ...change });
  const editRules = (change: Partial<Rules>) => edit({ rules: { ...draft.rules, ...change } });

  let working = $state<string | null>(null);
  async function act(what: string, work: () => Promise<unknown>): Promise<boolean> {
    working = what;
    try {
      return (await work()) !== false;
    } catch (error) {
      fail(error);
      return false;
    } finally {
      working = null;
      onchange();
      void setup.reload();
    }
  }

  async function form(event: SubmitEvent) {
    event.preventDefault();
    if (working) return;
    const body = {
      name: draft.name.trim().toLowerCase(),
      leader: draft.leader,
      followers: usable.map((i) => i.name).filter((name) => name !== draft.leader && draft.members[name]),
      remote: draft.remote,
      rules: draft.rules,
    };
    if (await act("form", () => unlessBusy((force) => unwrap(api.PUT("/system/group", { params: { query: { force } }, body }))))) {
      edited = null;
      done(t("system.group.forming"));
    }
  }

  async function dissolve(group: string, local: boolean) {
    const yes = await confirm({
      title: t(local ? "system.group.dissolveAsk" : "system.group.leaveAsk", { group }),
      message: t(local ? "system.group.dissolveText" : "system.group.leaveText"),
      confirmLabel: t(local ? "system.group.dissolve" : "system.group.leave"),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (!yes) return;
    if (await act("dissolve", () => unlessBusy((force) => unwrap(api.DELETE("/system/group", { params: { query: { force } } }))))) {
      edited = null;
      done(t("system.group.forming"));
    }
  }

  let guest = $state("");
  let invitation = $state.raw<Schemas["GroupInvitationDto"] | null>(null);
  async function invite(event: SubmitEvent) {
    event.preventDefault();
    const name = guest.trim().toLowerCase();
    if (!name || working) return;
    await act("invite", async () => {
      invitation = await unwrap(api.POST("/system/group/invitations", { body: { name } }));
      guest = "";
    });
  }
  async function copy(code: string) {
    try {
      await navigator.clipboard.writeText(code);
      done(t("system.group.copied"));
    } catch {
      // Browsers allow it only on https and localhost.
      fail(new Error(t("system.group.copyFailed")));
    }
  }

  let code = $state("");
  async function join(event: SubmitEvent) {
    event.preventDefault();
    if (!code.trim() || working) return;
    const body = { code };
    if (await act("join", () => unlessBusy((force) => unwrap(api.POST("/system/group/join", { params: { query: { force } }, body }))))) {
      code = "";
      done(t("system.group.forming"));
    }
  }

  function describe(data: Setup): string {
    const group = data.name ?? "";
    return data.role === "leader"
      ? t("system.group.leads", { group })
      : t("system.group.follows", { group, url: data.leaderUrl ?? "" });
  }
</script>

<div class="stack">
  <Card title={t("system.group.title")} level={3}>
    <Load res={setup}>
      {#snippet children(data)}
        {const grouped = $derived(data.role !== "standalone")}
        {const local = $derived(!grouped || usable.some((i) => i.group === data.name && i.role === "leader"))}
        <p class="muted">{t("system.group.intro")}</p>
        {#if grouped}
          <p>{describe(data)}</p>
          {#if data.role === "leader"}
            <p>{t("system.group.linked", { up: String(peers.filter((p) => p.link === "up").length), total: String(data.followers.length) })}</p>
          {/if}
          {#if data.source === "file"}<p class="muted">{t("system.group.file")}</p>{/if}
        {/if}
        {#if !grouped && other}
          <p>{t("system.group.other", { group: other.group ?? "", name: other.name })}</p>
        {:else if local}
          {#if usable.length < 2 && !grouped}<p>{t("system.group.needTwo")}</p>{/if}
          <form onsubmit={form}>
            <TextInput label={t("system.group.name")} value={draft.name} oninput={(name) => edit({ name })} name="group" autocomplete="off" maxlength={32} />
            <Select
              label={t("system.group.leader")}
              value={draft.leader}
              options={usable.map((i) => ({ value: i.name, label: i.name }))}
              placeholder={t("system.group.choose")}
              closeLabel={t("system.close")}
              emptyText={t("system.group.empty")}
              onchange={(leader) => edit({ leader })}
            />
            {#if usable.length > 1}
              <fieldset>
                <legend>{t("system.group.followers")}</legend>
                {#each usable.filter((i) => i.name !== draft.leader) as instance (instance.name)}
                  <Switch
                    label={instance.name}
                    checked={draft.members[instance.name] ?? false}
                    onchange={(on) => edit({ members: { ...draft.members, [instance.name]: on } })}
                  />
                {/each}
              </fieldset>
            {/if}
            {#if draft.remote.length > 0}
              <fieldset>
                <legend>{t("system.group.remote")}</legend>
                {#each draft.remote as name (name)}
                  <div class="remote">
                    <span>{name}</span>
                    <Button variant="ghost" onclick={() => edit({ remote: draft.remote.filter((r) => r !== name) })}>{t("system.group.drop", { name })}</Button>
                  </div>
                {/each}
              </fieldset>
            {/if}
            <fieldset>
              <legend>{t("system.group.rules")}</legend>
              <NumberInput
                label={t("system.group.wait")}
                help={t("system.group.waitHelp")}
                value={draft.rules.maxWaitS}
                unit="s"
                min={0}
                max={3600}
                decimals={0}
                required
                invalidText={t("system.group.waitInvalid")}
                onchange={(value) => value !== null && editRules({ maxWaitS: Math.round(value) })}
              />
              <Segmented
                label={t("system.group.lost")}
                value={draft.rules.onLeaderLost}
                options={(["continue", "pause", "abort"] as const).map((value) => ({ value, label: t(`system.group.lost.${value}`) }))}
                onchange={(value) => editRules({ onLeaderLost: value as Rules["onLeaderLost"] })}
              />
              <Switch label={t("system.group.target")} checked={draft.rules.followTarget} onchange={(followTarget) => editRules({ followTarget })} />
              <Switch label={t("system.group.sequence")} checked={draft.rules.followGroupSequence} onchange={(followGroupSequence) => editRules({ followGroupSequence })} />
            </fieldset>
            <p class="muted">{t("system.group.restart")}</p>
            <div class="actions">
              <Button type="submit" variant="primary" busy={working === "form"} disabledReason={reason} explain>
                {t(grouped ? "system.group.change" : "system.group.form")}
              </Button>
            </div>
          </form>
        {/if}
        {#if grouped}
          <div class="actions">
            <Button variant="danger" busy={working === "dissolve"} disabledReason={reason} onclick={() => void dissolve(data.name ?? "", local)}>
              {t(local ? "system.group.dissolve" : "system.group.leave")}
            </Button>
          </div>
        {/if}
      {/snippet}
    </Load>
  </Card>

  {#if setup.data?.role === "leader"}
    <Card title={t("system.group.inviteTitle")} level={3}>
      <p class="muted">{t("system.group.inviteText")}</p>
      <form onsubmit={invite}>
        <TextInput label={t("system.group.inviteName")} bind:value={guest} name="guest" autocomplete="off" maxlength={32} />
        <div class="actions">
          <Button type="submit" busy={working === "invite"} disabledReason={reason ?? (guest.trim() ? undefined : t("system.group.nameFirst"))}>{t("system.group.invite")}</Button>
        </div>
      </form>
      {#if invitation}
        {const current = $derived(invitation)}
        <p><strong>{t("system.group.code", { name: current.name })}</strong></p>
        <code>{current.code}</code>
        <p class="muted">{t("system.group.codeHelp")}</p>
        <div class="actions"><Button onclick={() => void copy(current.code)}>{t("system.group.copy")}</Button></div>
      {/if}
    </Card>
  {:else if setup.data?.role === "standalone"}
    <Card title={t("system.group.joinTitle")} level={3}>
      <p class="muted">{t("system.group.joinText")}</p>
      <form onsubmit={join}>
        <TextInput label={t("system.group.joinCode")} bind:value={code} name="code" autocomplete="off" />
        <div class="actions">
          <Button type="submit" busy={working === "join"} disabledReason={reason ?? (code.trim() ? undefined : t("system.group.codeFirst"))}>{t("system.group.join")}</Button>
        </div>
      </form>
    </Card>
  {/if}
</div>

<style>
  .stack,
  form,
  fieldset {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }

  .stack {
    gap: var(--space-section);
  }

  fieldset {
    border: 0;
    padding: 0;
  }

  legend {
    font-weight: var(--weight-strong);
    padding-bottom: var(--space-2);
  }

  .remote,
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
  }

  .muted {
    color: var(--color-ink-muted);
  }

  code {
    overflow-wrap: anywhere;
    user-select: all;
    padding: var(--space-2);
    border: var(--stroke-line) solid var(--color-line-subtle);
  }
</style>
