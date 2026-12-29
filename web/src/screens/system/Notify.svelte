<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, ApiProblem, unwrap, type Schemas } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { problemText, refusedText, t } from "$core/i18n.svelte";
  import { runJob } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Badge, Button, Card, EmptyState, Select, Switch, TextInput, confirm } from "$ui";
  import { blocked, done, fail, known } from "./common";
  import Load from "./Load.svelte";

  type Channel = Schemas["NotificationChannel"];

  /** Fields of each kind; `secret` ones are write-only. */
  const FIELDS: Record<string, { name: string; secret?: boolean; required?: boolean }[]> = {
    ntfy: [{ name: "server" }, { name: "topic", required: true }, { name: "token", secret: true }],
    pushover: [
      { name: "appToken", secret: true, required: true },
      { name: "userKey", secret: true, required: true },
      { name: "device" },
    ],
    discord: [{ name: "webhookUrl", secret: true, required: true }],
    webhook: [{ name: "url", secret: true, required: true }, { name: "token", secret: true }],
  };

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
  const missing = $derived(!name.trim() || FIELDS[kind]!.some((f) => f.required && !values[f.name]?.trim()));

  async function add() {
    adding = true;
    formError = "";
    refused = {};
    const settings: Record<string, string> = { kind };
    for (const field of FIELDS[kind]!) {
      const text = values[field.name]?.trim();
      if (text) settings[field.name] = text;
    }
    try {
      await unwrap(
        api.POST("/notifications/channels", {
          body: { name: name.trim(), settings: settings as unknown as Schemas["ChannelSettingsInput"] },
        }),
      );
      name = "";
      values = {};
      if (form) form.open = false;
      done(t("system.notify.added"));
      await channels.reload();
    } catch (error) {
      const shown = ["name", ...FIELDS[kind]!.map((field) => field.name)];
      for (const item of error instanceof ApiProblem ? error.errors : []) {
        const field = item.pointer.split("/").at(-1) ?? "";
        if (shown.includes(field)) refused[field] = refusedText(item);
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
            if (!missing) void add();
          }}
        >
          <Select
            label={t("system.notify.service")}
            bind:value={kind}
            options={kinds.map((k) => ({ value: k, label: t(`system.notify.kind.${k}`) }))}
            placeholder={t("system.notify.service")}
            closeLabel={t("system.close")}
            emptyText=""
            onchange={() => ((values = {}), (refused = {}), (formError = ""))}
          />
          <TextInput label={t("system.notify.name")} bind:value={name} maxlength={64} error={refused.name} />
          {#each FIELDS[kind]! as field (`${kind} ${field.name}`)}
            <TextInput
              label={`${t(`system.notify.field.${field.name}`)}${field.required ? "" : ` (${t("system.notify.optional")})`}`}
              type={field.secret ? "password" : "text"}
              autocomplete={field.secret ? "new-password" : "off"}
              value={values[field.name] ?? ""}
              error={refused[field.name]}
              oninput={(next) => (values[field.name] = next)}
            />
          {/each}
          <p class="muted">{t("system.notify.secretHint")}</p>
          {#if formError}<p class="problem" role="alert">{formError}</p>{/if}
          <Button type="submit" variant="primary" busy={adding} disabledReason={blocked("admin") ?? (missing ? t("system.notify.required") : undefined)}>
            {t("system.notify.save")}
          </Button>
        </form>
      </details>
    {/if}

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
