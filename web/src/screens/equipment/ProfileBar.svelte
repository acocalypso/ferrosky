<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { Select } from "$ui";
  import { fail } from "./live.svelte";

  interface Props {
    profiles: Schemas["ProfileSummary"][];
    active: string;
    reason: string | undefined;
  }
  let { profiles, active, reason }: Props = $props();

  let picked = $state<string | null>(null);

  async function activate(id: string) {
    try {
      await unwrap(api.PUT("/profiles/active", { body: { id } }));
    } catch (error) {
      picked = null;
      fail(error);
    }
  }
  $effect(() => {
    // The daemon's answer wins over the pick.
    if (active) picked = null;
  });
</script>

<Select
  label={t("equipment.profile")}
  bind:value={() => picked ?? active, (v) => (picked = v)}
  options={profiles.map((p) => ({ value: p.id, label: p.name }))}
  placeholder={t("equipment.profile")}
  closeLabel={t("equipment.close")}
  emptyText={t("equipment.noProfiles")}
  {...reason ? { disabledReason: reason } : {}}
  onchange={activate}
/>
