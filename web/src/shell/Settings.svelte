<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Settings of this browser. */
  import { getToken } from "$core/api";
  import { daemonUrl, IN_APP, setDaemonUrl } from "$core/daemon";
  import { locale, setLocale, t, type Locale } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Segmented, Slider, toast } from "$ui";
  import { theme, type Theme } from "./theme.svelte";

  interface Props {
    /** Offer another daemon and signing out. */
    connection?: boolean;
  }
  let { connection = true }: Props = $props();

  async function signOut() {
    if (!(await session.logout())) toast({ tone: "warning", text: t("shell.signOutNotRevoked") });
  }
</script>

<Segmented
  label={t("shell.theme")}
  value={theme.current}
  options={(["day", "dark", "night"] as const).map((value) => ({ value, label: t(`shell.theme.${value}`) }))}
  onchange={(value) => theme.set(value as Theme)}
/>
{#if theme.current === "night"}
  <Slider
    label={t("shell.brightness")}
    min={30}
    max={100}
    step={5}
    unit="%"
    value={Math.round(theme.brightness * 100)}
    oninput={(value) => theme.setBrightness(value / 100)}
  />
{/if}
<Segmented
  label={t("shell.language")}
  value={locale.current}
  options={[
    { value: "en", label: "English" },
    { value: "de", label: "Deutsch" },
  ]}
  onchange={(value) => void setLocale(value as Locale)}
/>
{#if IN_APP && connection}
  <p class="daemon">{t("shell.connect.current", { address: daemonUrl() })}</p>
  <Button onclick={() => setDaemonUrl(null)}>{t("shell.connect.other")}</Button>
{/if}
{#if connection && session.phase !== "needsLogin" && getToken() !== null}
  <Button onclick={() => void signOut()}>{t("shell.signOut")}</Button>
{/if}

<style>
  .daemon {
    overflow-wrap: anywhere;
  }
</style>
