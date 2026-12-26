<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { Button, Card, Switch, TextInput } from "$ui";
  import { blocked, fail, known } from "./common";

  const MAX_BYTES = 2 * 1024 * 1024;

  let picker = $state<HTMLInputElement>();
  let request = $state<Schemas["ImportRequest"] | null>(null);
  let preview = $state<Schemas["ImportPreview"] | null>(null);
  let outcome = $state("");
  let name = $state("");
  let overwrite = $state(false);
  let busy = $state(false);

  function forget() {
    request = null;
    preview = null;
    outcome = "";
    overwrite = false;
  }

  async function choose(input: HTMLInputElement) {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    forget();
    if (file.size > MAX_BYTES) {
      outcome = t("core.error.nina-import-too-large");
      return;
    }
    busy = true;
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      // Old N.I.N.A. files may be UTF-16.
      const encoding = bytes[0] === 0xff ? "utf-16le" : bytes[0] === 0xfe ? "utf-16be" : "utf-8";
      const body = { fileName: file.name, content: new TextDecoder(encoding).decode(bytes) };
      preview = await unwrap(api.POST("/import/nina/preview", { body }));
      name = preview.profileName ?? "";
      request = body;
    } catch (error) {
      fail(error);
    } finally {
      busy = false;
    }
  }

  async function apply() {
    if (!request) return;
    busy = true;
    try {
      const body = { ...request, overwrite, profileName: name };
      const result = await unwrap(api.POST("/import/nina/apply", { body }));
      forget();
      outcome = result.profileName
        ? t("core.import.done-profile", { name: result.profileName, flats: result.added })
        : t("core.import.done", {
            what: t(`core.import.kind-${result.kind}`),
            added: result.added,
            replaced: result.replaced,
            kept: result.kept,
          });
    } catch (error) {
      fail(error);
    } finally {
      busy = false;
    }
  }

  type Line = Schemas["ImportLine"];

  function group(line: Line): number {
    if (line.status === "take") return 0;
    if (line.status === "skip") return 3;
    return overwrite ? 1 : 2;
  }

  function text(line: Line): string {
    const item = line.name && line.field === "device" ? known(`core.import.device-${line.name}`, line.name) : line.name;
    const label = [known(`core.import.field-${line.field}`, line.field), item].filter(Boolean).join(" ");
    const value =
      line.value === "true"
        ? t("core.import.value-yes")
        : line.value === "false"
          ? t("core.import.value-no")
          : line.value;
    return value ? `${label}: ${value}` : label;
  }

  const groups = $derived(
    ["taken", "replaced", "kept", "skipped"]
      .map((key, index) => ({
        key,
        lines: (preview?.lines ?? []).filter((line) => line.field !== "profileName" && group(line) === index),
      }))
      .filter((entry) => entry.lines.length > 0),
  );
  const changes = $derived(groups.some((entry) => entry.key === "taken" || entry.key === "replaced"));
  const conflicts = $derived(preview?.lines.some((line) => line.status === "keep" || line.status === "replace"));
</script>

<Card title={t("core.import.title")} level={3}>
  <p class="muted">{t("core.import.intro")}</p>
  <input
    bind:this={picker}
    type="file"
    hidden
    accept=".profile,.hrz,.hpts,.txt,.ninaTargetSet,.xml,.csv"
    aria-label={t("core.import.file")}
    onchange={(event) => void choose(event.currentTarget)}
  />
  <Button {busy} disabledReason={blocked("control")} onclick={() => picker?.click()}>
    {t("core.import.open")}
  </Button>
  {#if outcome}<p role="status">{outcome}</p>{/if}
  {#if preview && request}
    <p>{request.fileName}: {t(`core.import.kind-${preview.kind}`)}</p>
    {#if preview.kind === "profile"}
      <TextInput label={t("core.import.profile-name")} bind:value={name} />
    {/if}
    {#if conflicts}
      <Switch label={t("core.import.overwrite")} bind:checked={overwrite} />
    {/if}
    {#each groups as entry (entry.key)}
      <h4>{t(`core.import.group-${entry.key}`)}</h4>
      <ul>
        {#each entry.lines as line, index (index)}
          <li>
            {text(line)}
            {#if line.reason}<span class="muted">{known(`core.import.reason-${line.reason}`, line.reason)}</span>{/if}
          </li>
        {/each}
      </ul>
    {/each}
    <div class="actions">
      <Button
        variant="primary"
        {busy}
        disabledReason={blocked("control") ?? (changes ? undefined : t("core.import.nothing"))}
        onclick={() => void apply()}
      >
        {t("core.import.apply")}
      </Button>
      <Button onclick={forget}>{t("core.import.close")}</Button>
    </div>
  {/if}
</Card>

<style>
  .muted {
    color: var(--color-ink-muted);
  }
  h4 {
    margin: 0;
  }
  ul {
    margin: 0;
    padding-inline-start: var(--space-4);
    overflow-wrap: anywhere;
  }
  li .muted {
    display: block;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
</style>
