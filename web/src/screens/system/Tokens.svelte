<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Paired devices and tokens, and a pairing code. Token secrets are never given out. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Card, confirm } from "$ui";
  import { blocked, done, fail } from "./common";
  import Load from "./Load.svelte";
  import { countdown, secondsLeft } from "./logic";

  type Token = Schemas["TokenDto"];

  const tokens = resource((signal) => unwrap(api.GET("/system/tokens", { signal })));
  // Older daemons cannot say who we are; then no entry is marked.
  const me = resource((signal) => unwrap(api.GET("/system/principal", { signal })));

  let revoking = $state<Record<string, boolean>>({});

  async function revoke(token: Token) {
    const self = me.data?.kind === "token" && me.data.name === token.name;
    const ok = await confirm({
      title: t("system.access.revokeTitle"),
      message: t(self ? "system.access.revokeSelf" : "system.access.revokeBody", { name: token.name }),
      confirmLabel: t("system.access.revoke"),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (!ok) return;
    revoking[token.name] = true;
    try {
      await unwrap(api.DELETE("/system/tokens/{name}", { params: { path: { name: token.name } } }));
      done(t("system.access.revoked", { name: token.name }));
      await tokens.reload();
    } catch (error) {
      fail(error);
    } finally {
      revoking[token.name] = false;
    }
  }

  let code = $state.raw<(Schemas["PairingCodeDto"] & { skew: number }) | null>(null);
  let issuing = $state(false);
  let now = $state(Date.now());
  const left = $derived(code ? secondsLeft(code.expiresAt, now, code.skew) : 0);

  async function issue() {
    issuing = true;
    try {
      // The countdown runs on the daemon's clock, which may differ from this device's.
      const time = await unwrap(api.GET("/system/time"));
      const skew = Date.parse(time.utc) - Date.now();
      const issued = await unwrap(api.POST("/system/pairing/code", { body: {} }));
      now = Date.now();
      code = { ...issued, skew };
    } catch (error) {
      fail(error);
    } finally {
      issuing = false;
    }
  }

  $effect(() => {
    if (!code) return;
    const clock = setInterval(() => {
      now = Date.now();
      if (code && secondsLeft(code.expiresAt, now, code.skew) === 0) clearInterval(clock);
      // A used code adds an entry to the list; the daemon sends no event for it.
      if (Math.floor(now / 1000) % 5 === 0 && !document.hidden) void tokens.reload();
    }, 1000);
    return () => clearInterval(clock);
  });
</script>

<div class="grid">
  <Card title={t("system.access.pairTitle")} level={3}>
    <p>{t("system.access.pairHint")}</p>
    <Button variant="primary" busy={issuing} disabledReason={blocked("admin")} onclick={() => void issue()}>
      {t(code ? "system.access.newCode" : "system.access.code")}
    </Button>
    {#if code && left > 0}
      <p class="code" data-testid="pairing-code">{code.code}</p>
      <p class="tabular">{t("system.access.expires", { time: countdown(left) })}</p>
      <details>
        <summary>{t("system.access.link")}</summary>
        <p class="link">{code.link}</p>
      </details>
    {:else if code}
      <p role="status">{t("system.access.expired")}</p>
    {/if}
  </Card>

  <Card title={t("system.access.tokensTitle")} level={3}>
    <Load res={tokens}>
      {#snippet children(data)}
        <ul>
          {#each data as token (token.name)}
            <li>
              <div class="head">
                <strong>{token.name}</strong>
                <Badge label={t(`system.scope.${token.scope}`)} />
                {#if me.data?.kind === "token" && me.data.name === token.name}<Badge label={t("system.access.you")} tone="info" />{/if}
              </div>
              <p class="muted">
                {t("system.access.created", { at: formatDateTime(token.createdAt) })}{#if token.expiresAt}, {t("system.access.until", { at: formatDateTime(token.expiresAt) })}{/if}
              </p>
              <Button busy={revoking[token.name] ?? false} disabledReason={blocked("admin")} onclick={() => void revoke(token)}>
                {t("system.access.revokeName", { name: token.name })}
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

  .code {
    font-family: var(--font-mono);
    font-size: var(--text-title);
    font-weight: var(--weight-strong);
    overflow-wrap: anywhere;
    user-select: all;
  }

  .link {
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
    user-select: all;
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
