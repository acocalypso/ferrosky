<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The way in: the first device sets the password, every further one signs in with it. */
  import { onMount } from "svelte";
  import { api, unwrap, type Schemas } from "$core/api";
  import { daemonUrl, IN_APP, setDaemonUrl } from "$core/daemon";
  import { problemText, t } from "$core/i18n.svelte";
  import { deviceName } from "$core/native";
  import { session } from "$core/session.svelte";
  import { Button, Card, Icon, IconButton, Skeleton, Switch, TextInput } from "$ui";
  import Brand from "./Brand.svelte";
  import { passwordProblem } from "./password";
  import Settings from "./Settings.svelte";
  import { theme } from "./theme.svelte";

  let access = $state.raw<Schemas["AccessStatusDto"] | null>(null);
  let password = $state("");
  let repeated = $state("");
  let visible = $state(false);
  let token = $state("");
  let checked = $state(false);
  let busy = $state<"password" | "token" | null>(null);
  let failure = $state.raw<unknown>(null);

  const mode = $derived(
    access === null ? "unknown" : access.passwordSet ? "login" : access.setupOpen ? "setup" : "closed",
  );
  const weak = $derived(mode === "setup" && checked ? passwordProblem(password, repeated) : null);

  async function look() {
    failure = null;
    try {
      access = await unwrap(api.GET("/system/access"));
    } catch (error) {
      failure = error;
    }
  }
  onMount(() => void look());

  async function enter(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    checked = true;
    if (mode === "setup" ? passwordProblem(password, repeated) : password === "") return;
    busy = "password";
    failure = null;
    try {
      await session.enter(mode === "setup" ? "setup" : "login", password, deviceName());
    } catch (error) {
      await look();
      failure = error;
    } finally {
      busy = null;
    }
  }

  async function useToken(event: SubmitEvent) {
    event.preventDefault();
    const value = token.trim();
    if (!value || busy) return;
    busy = "token";
    failure = null;
    try {
      await session.loginWithToken(value);
    } catch (error) {
      failure = error;
    } finally {
      busy = null;
    }
  }

  /* A first visit without a token is not an error. */
  const rejected = $derived(session.error?.reason === "auth-token-required" ? null : session.error);
  const problem = $derived(failure ?? rejected);
  const title = $derived(t(mode === "setup" ? "shell.login.setupTitle" : "shell.login.title"));
  $effect(() => {
    document.title = `${title} - Ferrosky`;
  });
</script>

<main class="login">
  <Brand />
  <header>
    <h1>{title}</h1>
    <IconButton
      icon="night"
      label={t("shell.nightSwitch")}
      pressed={theme.current === "night"}
      onclick={() => theme.toggleNight()}
    />
  </header>
  {#if problem}<p class="note" role="alert"><Icon name="alert" /><span>{problemText(problem)}</span></p>{/if}

  {#if mode === "unknown"}
    {#if failure}
      <Button onclick={() => void look()}>{t("shell.retry")}</Button>
    {:else}
      <Skeleton label={t("shell.starting")} />
    {/if}
  {:else if mode === "closed"}
    <p class="note" role="status"><Icon name="info" /><span>{t("shell.login.closed")}</span></p>
    <Button onclick={() => void look()}>{t("shell.login.closedRetry")}</Button>
  {:else}
    <Card>
      <form onsubmit={enter}>
        {#if mode === "setup"}<p>{t("shell.login.setupHint")}</p>{/if}
        <TextInput
          label={t(mode === "setup" ? "shell.login.newPassword" : "shell.login.password")}
          help={mode === "setup" ? t("shell.login.passwordHelp") : undefined}
          error={weak === "rules" ? t("core.error.access-password-rules") : undefined}
          type={visible ? "text" : "password"}
          autocomplete={mode === "setup" ? "new-password" : "current-password"}
          bind:value={password}
          name="password"
        />
        {#if mode === "setup"}
          <TextInput
            label={t("shell.login.repeat")}
            error={weak === "different" ? t("shell.login.different") : undefined}
            type={visible ? "text" : "password"}
            autocomplete="new-password"
            bind:value={repeated}
            name="repeat"
          />
        {/if}
        <Switch label={t("shell.login.show")} checked={visible} onchange={(on) => (visible = on)} />
        <Button type="submit" variant="primary" block busy={busy === "password"}>
          {t(mode === "setup" ? "shell.login.setUp" : "shell.login.signIn")}
        </Button>
        {#if mode === "login"}<p class="muted">{t("shell.login.forgotten")}</p>{/if}
      </form>
    </Card>
  {/if}
  {#if session.insecure}<p class="muted">{t("shell.insecure")}</p>{/if}

  <details>
    <summary>{t("shell.login.advanced")}</summary>
    <form onsubmit={useToken}>
      <TextInput label={t("shell.login.token")} help={t("shell.login.tokenHelp")} type="password" bind:value={token} name="token" />
      <Button type="submit" block busy={busy === "token"}>{t("shell.login.useToken")}</Button>
    </form>
  </details>

  <details>
    <summary>{t("shell.settings")}</summary>
    <div class="settings"><Settings connection={!IN_APP} /></div>
  </details>
  {#if IN_APP}
    <p class="muted">{t("shell.connect.current", { address: daemonUrl() })}</p>
    <Button onclick={() => setDaemonUrl(null)}>{t("shell.connect.other")}</Button>
  {/if}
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

  .muted {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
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
