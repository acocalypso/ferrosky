<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, ApiProblem, unwrap, type Schemas } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { problemText, refusedText, t } from "$core/i18n.svelte";
  import { runJob } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Badge, Button, Card, EmptyState, Segmented, Select, Switch, TextInput, confirm } from "$ui";
  import { blocked, done, fail, known } from "./common";
  import Load from "./Load.svelte";
  import { FIELDS, fieldOf, lacks, mistakes, settingsOf, type ChannelField } from "./notify";
  import ReportSettings from "./ReportSettings.svelte";

  type Channel = Schemas["NotificationChannel"];

  const kinds = $derived((session.capabilities?.notificationChannels ?? []).filter((k) => k in FIELDS));
  const channels = resource(async (signal) => (await unwrap(api.GET("/notifications/channels", { signal }))).items);
  const deliveries = resource(
    async (signal) =>
      (await unwrap(api.GET("/notifications/deliveries", { params: { query: { limit: 10 } }, signal }))).items,
    { topics: ["notification.delivered", "notification.failed"] },
  );

  let busy = $state<Record<string, boolean>>({});

  async function act(key: string, request: () => Promise<unknown>): Promise<void> {
    busy[key] = true;
    try {
      await request();
    } catch (error) {
      fail(error);
    } finally {
      await channels.reload();
      busy[key] = false;
    }
  }

  const toggle = (channel: Channel, enabled: boolean) =>
    act(`toggle ${channel.id}`, () =>
      unwrap(
        api.PUT("/notifications/channels/{id}", {
          params: { path: { id: channel.id }, header: { "If-Match": channel.etag } },
          // Secrets come back as `{set: true}`, which keeps the stored value.
          body: { name: channel.name, enabled, rules: channel.rules, settings: channel.settings },
        }),
      ),
    );

  const test = (channel: Channel) =>
    act(`test ${channel.id}`, async () => {
      await runJob(() =>
        unwrap(api.POST("/notifications/channels/{id}/test", { params: { path: { id: channel.id } } })),
      ).done;
      done(t("system.notify.testOk", { channel: channel.name }));
    });

  async function remove(channel: Channel) {
    const ok = await confirm({
      title: t("system.notify.deleteTitle"),
      message: t("system.notify.deleteBody", { channel: channel.name }),
      confirmLabel: t("system.notify.delete"),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (!ok) return;
    await act(`delete ${channel.id}`, () =>
      unwrap(
        api.DELETE("/notifications/channels/{id}", {
          params: { path: { id: channel.id }, header: { "If-Match": channel.etag } },
        }),
      ),
    );
  }

  let kind = $state("ntfy");
  let name = $state("");
  let values = $state<Record<string, string>>({});
  let adding = $state(false);
  let formError = $state("");
  /** Refused values by field name. */
  let refused = $state<Record<string, string>>({});
  let form: HTMLDetailsElement | undefined = $state();
  /** Fields the user has left: a mistake shows only after that. */
  let left = $state<Record<string, boolean>>({});
  const missing = $derived(!name.trim() || lacks(kind, values));
  const wrong = $derived(mistakes(kind, values));
  const problemOf = (field: string): string | undefined => {
    if (refused[field]) return refused[field];
    // A sender is needed because of the user name, so leaving that one is enough.
    const seen = left[field] || (field === "from" && left.username);
    return seen && wrong[field] ? t(`system.notify.${wrong[field]}`) : undefined;
  };
  const labelOf = (field: ChannelField) => {
    const label = t(`system.notify.field.${field.label ?? field.name}`);
    return field.required || field.explained ? label : `${label} (${t("system.notify.optional")})`;
  };
  function clear(): void {
    values = {};
    left = {};
    refused = {};
    formError = "";
  }

  async function add() {
    adding = true;
    formError = "";
    refused = {};
    try {
      await unwrap(
        api.POST("/notifications/channels", {
          body: { name: name.trim(), settings: settingsOf(kind, values) },
        }),
      );
      name = "";
      clear();
      if (form) form.open = false;
      done(t("system.notify.added"));
      await channels.reload();
    } catch (error) {
      for (const item of error instanceof ApiProblem ? error.errors : []) {
        const field = fieldOf(kind, item.pointer);
        if (field) refused[field] = refusedText(item);
      }
      if (Object.keys(refused).length === 0) formError = problemText(error);
    } finally {
      adding = false;
    }
  }
</script>

<p class="muted">{t("system.notify.intro")}</p>
<Load res={channels}>
  {#snippet children(data)}
    <div class="grid">
      {#each data as channel (channel.id)}
        <Card title={channel.name} level={3}>
          <p class="muted">{known(`system.notify.kind.${channel.settings.kind}`, channel.settings.kind)}, {channel.target}</p>
          <Switch
            label={t("system.notify.enabled")}
            checked={channel.enabled}
            busy={busy[`toggle ${channel.id}`] ?? false}
            disabledReason={blocked("admin")}
            onchange={(next) => void toggle(channel, next)}
          />
          <div class="actions">
            <Button busy={busy[`test ${channel.id}`] ?? false} disabledReason={blocked("control")} onclick={() => void test(channel)}>
              {t("system.notify.test")}
            </Button>
            <Button variant="ghost" busy={busy[`delete ${channel.id}`] ?? false} disabledReason={blocked("admin")} onclick={() => void remove(channel)}>
              {t("system.notify.delete")}
            </Button>
          </div>
        </Card>
      {:else}
        <EmptyState icon="info" title={t("system.notify.none")} />
      {/each}
    </div>

    {#if !session.can("admin")}
      <p class="muted">{t("system.notify.adminOnly")}</p>
    {:else if kinds.length}
      <details bind:this={form}>
        <summary>{t("system.notify.add")}</summary>
        <form
          onsubmit={(event) => {
            event.preventDefault();
            if (!missing && Object.keys(wrong).length === 0) void add();
          }}
        >
          <Select
            label={t("system.notify.service")}
            bind:value={kind}
            options={kinds.map((k) => ({ value: k, label: t(`system.notify.kind.${k}`) }))}
            placeholder={t("system.notify.service")}
            closeLabel={t("system.close")}
            emptyText=""
            onchange={clear}
          />
          <TextInput label={t("system.notify.name")} bind:value={name} maxlength={64} error={refused.name} />
          {#each FIELDS[kind]! as field (`${kind} ${field.name}`)}
            {#if field.choice}
              <Segmented
                label={labelOf(field)}
                value={values[field.name] ?? field.choice[0]!}
                options={field.choice.map((value) => ({ value, label: t(`system.notify.${field.name}.${value}`) }))}
                error={refused[field.name]}
                onchange={(next) => (values[field.name] = next)}
              />
            {:else}
              <TextInput
                label={labelOf(field)}
                type={field.secret ? "password" : "text"}
                autocomplete={field.secret ? "new-password" : "off"}
                inputmode={field.number ? "numeric" : undefined}
                value={values[field.name] ?? ""}
                help={field.help && t(`system.notify.${field.help}`)}
                error={problemOf(field.name)}
                oninput={(next) => (values[field.name] = next)}
                onchange={() => (left[field.name] = true)}
              />
            {/if}
          {/each}
          <p class="muted">{t("system.notify.secretHint")}</p>
          {#if formError}<p class="problem" role="alert">{formError}</p>{/if}
          <Button type="submit" variant="primary" explain busy={adding} disabledReason={blocked("admin") ?? (missing ? t("system.notify.required") : Object.keys(wrong).length > 0 ? t("system.notify.fixFields") : undefined)}>
            {t("system.notify.save")}
          </Button>
        </form>
      </details>
    {/if}

    <ReportSettings />

    <details>
      <summary>{t("system.notify.deliveries")}</summary>
      <Load res={deliveries}>
        {#snippet children(sent)}
          <ul>
            {#each sent as delivery (delivery.id)}
              <li>
                <Badge
                  label={t(delivery.outcome === "delivered" ? "system.notify.delivered" : "system.notify.failed")}
                  tone={delivery.outcome === "delivered" ? "success" : "danger"}
                />
                <span>{formatDateTime(delivery.at)}, {delivery.channelName}: {delivery.title}</span>
                {#if delivery.error}<span class="problem">{delivery.error}</span>{/if}
              </li>
            {:else}
              <li>{t("system.notify.noDeliveries")}</li>
            {/each}
          </ul>
        {/snippet}
      </Load>
    </details>
  {/snippet}
</Load>

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 18rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    max-width: 36rem;
  }

  ul {
    list-style: none;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
    padding-block: var(--space-2);
    overflow-wrap: anywhere;
  }

  p {
    overflow-wrap: anywhere;
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .problem {
    color: var(--color-danger);
  }
</style>
