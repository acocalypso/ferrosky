<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Brand from "./Brand.svelte";
  import { problemText, t } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, Icon, IconButton, TextInput } from "$ui";
  import Settings from "./Settings.svelte";
  import { theme } from "./theme.svelte";

  interface Props {
    /** A pairing link is being redeemed. */
    pairing?: boolean;
    /** Why redeeming the link failed. */
    pairError?: unknown;
  }
  let { pairing = false, pairError }: Props = $props();

  let code = $state("");
  let token = $state("");
  let busy = $state<"code" | "token" | null>(null);
  let failure = $state.raw<{ form: "code" | "token"; error: unknown } | null>(null);

  async function submit(event: SubmitEvent, form: "code" | "token") {
    event.preventDefault();
    const value = (form === "code" ? code : token).trim();
    if (!value || busy) return;
    busy = form;
    failure = null;
    try {
      if (form === "code") await session.redeemCode(value);
      else await session.loginWithToken(value);
    } catch (error) {
      failure = { form, error };
    } finally {
      busy = null;
    }
  }

  /* A first visit without a token is not an error. */
  const rejected = $derived(session.error?.reason === "auth-token-required" ? null : session.error);
  const problem = $derived(failure?.error ?? pairError ?? rejected);
  $effect(() => {
    document.title = `${t("shell.login.title")} - Ferrosky`;
  });
</script>

<main class="login">
  <Brand />
  <header>
    <h1>{t("shell.login.title")}</h1>
    <IconButton
      icon="night"
      label={t("shell.nightSwitch")}
      pressed={theme.current === "night"}
      onclick={() => theme.toggleNight()}
    />
  </header>
  {#if session.insecure}
    <p class="note"><Icon name="alert" /><span>{t("shell.insecure")}</span></p>
  {/if}
  {#if pairing}<p role="status">{t("shell.login.pairing")}</p>{/if}
  {#if problem}<p class="note" role="alert"><Icon name="alert" /><span>{problemText(problem)}</span></p>{/if}

  <Card title={t("shell.login.codeTitle")}>
    <form onsubmit={(e) => submit(e, "code")}>
      <TextInput label={t("shell.login.code")} help={t("shell.login.codeHelp")} bind:value={code} name="code" />
      <Button type="submit" variant="primary" block busy={busy === "code"}>{t("shell.login.pair")}</Button>
    </form>
  </Card>

  <details>
    <summary>{t("shell.login.advanced")}</summary>
    <form onsubmit={(e) => submit(e, "token")}>
      <TextInput
        label={t("shell.login.token")}
        help={t("shell.login.tokenHelp")}
        type="password"
        autocomplete="current-password"
        bind:value={token}
        name="token"
      />
      <Button type="submit" block busy={busy === "token"}>{t("shell.login.signIn")}</Button>
    </form>
  </details>

  <details>
    <summary>{t("shell.settings")}</summary>
    <div class="settings"><Settings /></div>
  </details>
</main>

<style>
  .login {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    max-width: 28rem;
    margin: min(6dvh, 4rem) auto;
    border-radius: var(--radius-card);
    border: var(--stroke-line) solid var(--color-line-subtle);
    background: var(--color-surface);
    padding: var(--space-4) var(--space-3) var(--space-6);
  }

  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }

  .note {
    display: flex;
    gap: var(--space-2);
    padding: var(--space-2) var(--space-3);
    border: var(--stroke-emphasis) dashed var(--color-warning);
    border-radius: var(--radius-card);
  }

  form,
  .settings {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding-top: var(--space-2);
  }

  details {
    border-top: var(--stroke-line) solid var(--color-line-subtle);
  }
</style>
