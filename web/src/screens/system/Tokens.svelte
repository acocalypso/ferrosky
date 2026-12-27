<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The access password, the signed-in devices and tokens. Token secrets are never given out. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Card, confirm, TextInput } from "$ui";
  import { passwordProblem } from "../../shell/password";
  import { blocked, done, fail } from "./common";
  import { shownToken } from "./logic";
  import Load from "./Load.svelte";

  type Token = Schemas["TokenDto"];

  const tokens = resource((signal) => unwrap(api.GET("/system/tokens", { signal })));
  // Older daemons cannot say who we are; then no entry is marked.
  const me = resource((signal) => unwrap(api.GET("/system/principal", { signal })));

  let revoking = $state<Record<string, boolean>>({});

  async function revoke(token: Token) {
    const self = me.data?.kind === "token" && me.data.name === token.name;
    const ok = await confirm({
      title: t("system.access.revokeTitle"),
      message: t(self ? "system.access.revokeSelf" : "system.access.revokeBody", { name: shownToken(token.name) }),
      confirmLabel: t("system.access.revoke"),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (!ok) return;
    revoking[token.name] = true;
    try {
      await unwrap(api.DELETE("/system/tokens/{name}", { params: { path: { name: token.name } } }));
      done(t("system.access.revoked", { name: shownToken(token.name) }));
      await tokens.reload();
    } catch (error) {
      fail(error);
    } finally {
      revoking[token.name] = false;
    }
  }

  const access = resource((signal) => unwrap(api.GET("/system/access", { signal })));
  let password = $state("");
  let repeated = $state("");
  let checked = $state(false);
  let saving = $state(false);
  const weak = $derived(checked ? passwordProblem(password, repeated) : null);

  async function save(event: SubmitEvent) {
    event.preventDefault();
    checked = true;
    if (saving || passwordProblem(password, repeated)) return;
    saving = true;
    try {
      await unwrap(api.PUT("/system/access/password", { body: { password } }));
      password = repeated = "";
      checked = false;
      done(t("system.access.passwordSaved"));
      await access.reload();
    } catch (error) {
      fail(error);
    } finally {
      saving = false;
    }
  }
</script>

<div class="grid">
  <Card title={t("system.access.passwordTitle")} level={3}>
    <form onsubmit={save}>
      <p>{t(access.data?.passwordSet === false ? "system.access.passwordMissing" : "system.access.passwordHint")}</p>
      <TextInput
        label={t("shell.login.newPassword")}
        help={t("shell.login.passwordHelp")}
        error={weak === "rules" ? t("core.error.access-password-rules") : undefined}
        type="password"
        autocomplete="new-password"
        bind:value={password}
        name="new-password"
      />
      <TextInput
        label={t("shell.login.repeat")}
        error={weak === "different" ? t("shell.login.different") : undefined}
        type="password"
        autocomplete="new-password"
        bind:value={repeated}
        name="repeat-password"
      />
      <Button type="submit" variant="primary" busy={saving} disabledReason={blocked("admin")}>{t("system.access.passwordSave")}</Button>
    </form>
  </Card>

  <Card title={t("system.access.tokensTitle")} level={3}>
    <Load res={tokens}>
      {#snippet children(data)}
        <ul>
          {#each data as token (token.name)}
            <li>
              <div class="head">
                <strong>{shownToken(token.name)}</strong>
                <Badge label={t(`system.scope.${token.scope}`)} />
                {#if me.data?.kind === "token" && me.data.name === token.name}<Badge label={t("system.access.you")} tone="info" />{/if}
              </div>
              <p class="muted">
                {t("system.access.created", { at: formatDateTime(token.createdAt) })}{#if token.expiresAt}, {t("system.access.until", { at: formatDateTime(token.expiresAt) })}{/if}
              </p>
              <Button busy={revoking[token.name] ?? false} disabledReason={blocked("admin")} onclick={() => void revoke(token)}>
                {t("system.access.revokeName", { name: shownToken(token.name) })}
              </Button>
            </li>
          {:else}
            <li>{t("system.access.none")}</li>
          {/each}
        </ul>
      {/snippet}
    </Load>
  </Card>
</div>

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 20rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }

  ul {
    list-style: none;
  }

  li {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--space-2);
    padding-block: var(--space-3);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    overflow-wrap: anywhere;
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .muted {
    color: var(--color-ink-muted);
  }
</style>
