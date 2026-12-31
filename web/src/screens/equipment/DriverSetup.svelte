<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * What to do when a device is not found: the attached USB devices with their drivers, the INDI
   * server with a search for the right driver, and Alpaca servers outside the network.
   */
  import { api, unwrap, type Schemas } from "$core/api";
  import { problemText, reasonText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Badge, Button, ErrorState, NumberInput, Segmented, Select, Skeleton, TextInput } from "$ui";
  import { mayUseSerial, search, SHOWN, usbName, withoutDriver } from "./drivers";
  import { blocked } from "./live.svelte";

  type Config = Required<Schemas["IndiServerConfigDto"]>;

  let open = $state(false);
  const usb = resource(async (signal) => (await unwrap(api.GET("/devices/usb", { signal }))).items, {
    topics: ["device.usbChanged"],
  });
  const missing = $derived(withoutDriver(usb.data ?? []));

  const server = resource((signal) => unwrap(api.GET("/indi/server", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });
  const drivers = resource(async (signal) => (await unwrap(api.GET("/indi/drivers", { signal }))).items, {
    topics: ["device.usbChanged"],
  });
  const ports = resource(async (signal) => (await unwrap(api.GET("/system/serial-ports", { signal }))).items ?? []);
  const alpaca = resource((signal) => unwrap(api.GET("/devices/alpaca/hosts", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });

  const setup = $derived(server.data?.setup);
  const configured = $derived(server.data?.configured ?? null);
  /** What the user changed; without a change the saved or the proposed settings show. */
  let edited = $state<Config | null>(null);
  const draft = $derived<Config>(
    edited ?? {
      mode: "remote",
      host: "127.0.0.1",
      port: 7624,
      ...(configured ?? setup?.proposal),
      drivers: (configured ?? setup?.proposal)?.drivers ?? [],
      ports: (configured ?? setup?.proposal)?.ports ?? {},
    },
  );
  const managed = $derived(draft.mode === "managed");
  const change = (patch: Partial<Config>) => (edited = { ...draft, ...patch });

  let query = $state("");
  const all = $derived(drivers.data ?? []);
  const hits = $derived(search(all, query));
  const suggested = $derived(all.filter((d) => (d.suggestedFor ?? []).length > 0 && !draft.drivers.includes(d.id)));
  // A generic USB serial adapter does not say what it is connected to: the user picks.
  const possible = $derived(all.filter((d) => (d.possibleFor ?? []).length > 0));
  const undecided = $derived(possible.length > 0 && !possible.some((d) => draft.drivers.includes(d.id)));
  const notInstalled = (d: (typeof all)[number]) =>
    d.package ? t("equipment.indiPackageMissing", { package: d.package }) : t("equipment.indiNotInstalled");
  const nameOf = (id: string) => all.find((d) => d.id === id)?.name ?? id;

  let busy = $state(false);
  let problem = $state("");
  const reason = $derived(blocked());
  const adminReason = $derived(reason ?? (session.can("admin") ? undefined : t("equipment.setupNeedAdmin")));
  const applyReason = $derived(
    adminReason ??
      (managed && !setup?.serverInstalled
        ? t("equipment.indiMissing")
        : managed && draft.drivers.length === 0
          ? t("equipment.indiNoneChosen")
          : undefined),
  );
  const because = (text: string | undefined) => (text ? { disabledReason: text } : {});

  async function run(action: () => Promise<unknown>) {
    busy = true;
    problem = "";
    try {
      await action();
    } catch (error) {
      problem = problemText(error);
    }
    await server.reload();
    busy = false;
  }

  const apply = () =>
    run(async () => {
      if (edited || !configured) {
        const { drivers, ports, ...rest } = draft;
        await unwrap(
          api.PUT("/indi/server", {
            body: managed ? { ...rest, host: "127.0.0.1", drivers, ports } : { ...rest, host: rest.host.trim(), drivers: [] },
          }),
        );
        edited = null;
      }
      await unwrap(api.POST("/indi/server/restart"));
    });

  function mode(value: string) {
    const other = setup?.otherServerPort;
    // A second server on this computer needs a port of its own.
    if (value === "managed") change({ mode: "managed", port: other === draft.port ? draft.port + 1 : draft.port });
    else change({ mode: "remote", port: other ?? draft.port });
  }
  const add = (id: string) => {
    change({ drivers: [...draft.drivers, id] });
    query = "";
  };
  function drop(id: string) {
    const ports = { ...draft.ports };
    delete ports[id];
    change({ drivers: draft.drivers.filter((it) => it !== id), ports });
  }
  function setPort(id: string, port: string) {
    const ports = { ...draft.ports };
    if (port) ports[id] = port;
    else delete ports[id];
    change({ ports });
  }
  const portOptions = $derived([
    { value: "", label: t("equipment.indiPortAutomatic") },
    ...(ports.data ?? []).map((p) => ({ value: p.name, label: [p.name, p.product ?? p.manufacturer].filter(Boolean).join(", ") })),
  ]);
  const portChoices = (id: string) => {
    const chosen = draft.ports[id];
    return chosen && !portOptions.some((o) => o.value === chosen) ? [...portOptions, { value: chosen, label: chosen }] : portOptions;
  };

  function searchAgain() {
    for (const it of [usb, server, drivers, ports]) void it.reload();
  }

  let address = $state("");
  const saveHosts = (urls: string[]) =>
    run(async () => {
      if (!alpaca.data) return;
      await unwrap(api.PUT("/devices/alpaca/hosts", { body: { ...alpaca.data, urls } }));
      address = "";
      await alpaca.reload();
    });
</script>

{#each missing as device (device.id)}
  <p class="notice" role="status"><Badge tone="warning" label={t("equipment.usbNotice", { device: usbName(device) })} /></p>
{/each}

<details class="setup" bind:open>
  <summary>{t("profile.rig-add-network")}</summary>
  {#if open}
    <div class="columns">
      <section>
        <h3>{t("equipment.setupTitle")}</h3>
        <p class="muted">{t("equipment.setupHint")}</p>
        <Button icon="search" onclick={searchAgain}>{t("equipment.searchAgain")}</Button>
        {#if usb.data}
          {#each usb.data.filter((d) => d.candidates.length > 0) as device (device.id)}
            {const ready = $derived(device.candidates.find((c) => c.installed && c.backend !== "indi"))}
            {const indi = $derived(device.candidates.find((c) => c.installed && c.backend === "indi"))}
            <div class="item">
              <strong>{usbName(device)}</strong>
              {#if ready}<span>{t("equipment.setupUsbReady", { name: ready.name })}</span>
              {:else if indi}<span>{t("equipment.setupUsbIndi", { driver: indi.driver ?? indi.name })}</span>
              {:else}
                <span>{t("equipment.setupUsbMissing")}</span>
                <ul>{#each device.candidates as candidate (candidate.name)}<li>{candidate.name}: {reasonText(candidate.installReason, candidate.installArgs, candidate.install)}</li>{/each}</ul>
              {/if}
            </div>
          {:else}
            <p class="muted">{t("equipment.setupUsbNone")}</p>
          {/each}
        {:else if usb.error}
          <ErrorState title={t("equipment.loadFailed")} message={problemText(usb.error)} retryLabel={t("equipment.retry")} onretry={searchAgain} />
        {:else}<Skeleton label={t("equipment.loading")} />{/if}
      </section>

      <section>
        <h3>{t("equipment.indiTitle")}</h3>
        {#if server.data && setup}
          <p>
            <Badge tone={server.data.running ? "success" : "neutral"} label={t(server.data.running ? "equipment.indiRunning" : "equipment.indiStopped")} />
            {#if server.data.running}{t("equipment.indiRunningHint")}{/if}
          </p>
          {#if server.data.managedSupported && !setup.serverInstalled}
            <div class="item" role="status">
              <strong>{t("equipment.indiMissing")}</strong>
              {#if setup.installCommand}
                <span>{t("equipment.indiInstall")}</span>
                <code>{setup.installCommand}</code>
              {:else}<span>{t("equipment.indiInstallOther")}</span>{/if}
            </div>
          {/if}
          {#if setup.silentDrivers?.length}
            <p role="status">{t("equipment.indiSilent", { drivers: setup.silentDrivers.map(nameOf).join(", ") })}</p>
          {/if}
          {#if setup.otherServerPort}<p>{t("equipment.indiOtherServer", { port: String(setup.otherServerPort) })}</p>{/if}
          {#if server.data.managedSupported}
            <Segmented
              label={t("equipment.indiSource")}
              options={[
                { value: "managed", label: t("equipment.indiOwn") },
                { value: "remote", label: t("equipment.indiExisting") },
              ]}
              value={draft.mode}
              {...because(adminReason)}
              onchange={mode}
            />
          {/if}
          {#if managed}
            {#each suggested as driver (driver.id)}
              <div class="row">
                <span class="name">{driver.name}<small>{t("equipment.indiSuggested", { device: (driver.suggestedFor ?? []).join(", ") })}</small></span>
                <Button aria-label={t("equipment.addNamed", { name: driver.name })} {...because(adminReason ?? (driver.installed ? undefined : notInstalled(driver)))} onclick={() => add(driver.id)}>{t("equipment.alpacaAdd")}</Button>
              </div>
            {/each}
            {#if undecided}
              <p>{t("equipment.indiPossible", { device: (possible[0]?.possibleFor ?? []).join(", ") })}</p>
              {#each possible as driver (driver.id)}
                <div class="row">
                  <span class="name">{driver.name}<small>{driver.installed ? driver.id : notInstalled(driver)}</small></span>
                  {#if driver.installed}
                    <Button aria-label={t("equipment.addNamed", { name: driver.name })} {...because(adminReason)} onclick={() => add(driver.id)}>{t("equipment.alpacaAdd")}</Button>
                  {/if}
                </div>
              {/each}
            {/if}
            <TextInput label={t("equipment.indiSearch")} type="search" help={t("equipment.indiSearchHint")} bind:value={query} />
            {#if query.trim()}
              {#each hits.slice(0, SHOWN) as { driver, title } (driver.id)}
                <div class="row">
                  <span class="name">{title}<small>{[driver.id, draft.drivers.includes(driver.id) ? t("equipment.indiAlreadyChosen") : driver.installed ? null : notInstalled(driver)].filter(Boolean).join(", ")}</small></span>
                  {#if !draft.drivers.includes(driver.id)}
                    <Button aria-label={t("equipment.addNamed", { name: title })} {...because(adminReason ?? (driver.installed ? undefined : notInstalled(driver)))} onclick={() => add(driver.id)}>{t("equipment.alpacaAdd")}</Button>
                  {/if}
                </div>
              {:else}<p role="status">{t("equipment.indiNoMatch")}</p>{/each}
              {#if hits.length > SHOWN}<p class="muted">{t("equipment.indiMore", { n: String(hits.length - SHOWN) })}</p>{/if}
            {/if}
            <h4>{t("equipment.indiChosen")}</h4>
            {#each draft.drivers as id (id)}
              {const driver = $derived(all.find((d) => d.id === id))}
              <div class="item">
                <div class="row">
                  <span class="name">{nameOf(id)}<small>{id}</small></span>
                  <Button variant="ghost" aria-label={t("equipment.removeNamed", { name: nameOf(id) })} {...because(adminReason)} onclick={() => drop(id)}>{t("equipment.remove")}</Button>
                </div>
                {#if driver && mayUseSerial(driver) && (portOptions.length > 1 || draft.ports[id])}
                  <Select label={t("equipment.indiSerialPort")} options={portChoices(id)} value={draft.ports[id] ?? ""} placeholder={t("equipment.indiPortAutomatic")} closeLabel={t("equipment.close")} emptyText={t("equipment.indiPortAutomatic")} {...because(adminReason)} onchange={(port) => setPort(id, port)} />
                {/if}
              </div>
            {:else}<p class="muted">{t("equipment.indiNoneChosen")}</p>{/each}
          {:else}
            <TextInput label={t("equipment.indiHost")} value={draft.host} {...because(adminReason)} oninput={(host) => change({ host })} />
          {/if}
          <NumberInput label={t("equipment.indiPort")} value={draft.port} min={1} max={65535} decimals={0} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: 1, max: 65535 })} {...because(adminReason)} onchange={(port) => port !== null && change({ port })} />
          {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
          <div class="actions">
            <Button variant="primary" {busy} {...because(applyReason)} onclick={apply}>{t("equipment.indiApply")}</Button>
            {#if server.data.running}<Button {...because(reason)} onclick={() => run(() => unwrap(api.POST("/indi/server/stop")))}>{t("equipment.indiStop")}</Button>{/if}
          </div>
          {#if applyReason && !adminReason}<p class="muted">{applyReason}</p>{/if}
        {:else if server.error}
          <ErrorState title={t("equipment.loadFailed")} message={problemText(server.error)} retryLabel={t("equipment.retry")} onretry={() => void server.reload()} />
        {:else}<Skeleton label={t("equipment.loading")} lines={4} />{/if}
      </section>

      <section>
        <h3>{t("equipment.alpacaTitle")}</h3>
        <p class="muted">{t("equipment.alpacaHint")}</p>
        {#each alpaca.data?.urls ?? [] as url (url)}
          <div class="row">
            <span class="name">{url}</span>
            <Button variant="ghost" aria-label={t("equipment.removeNamed", { name: url })} {...because(adminReason)} onclick={() => void saveHosts((alpaca.data?.urls ?? []).filter((it) => it !== url))}>{t("equipment.remove")}</Button>
          </div>
        {/each}
        <TextInput label={t("equipment.alpacaAddress")} help={t("equipment.alpacaExample")} inputmode="url" bind:value={address} {...because(adminReason)} />
        <Button {busy} {...because(adminReason ?? (address.trim() ? undefined : t("equipment.alpacaExample")))} onclick={() => void saveHosts([...(alpaca.data?.urls ?? []), address.trim()])}>{t("equipment.alpacaAdd")}</Button>
      </section>
    </div>
  {/if}
</details>

<style>
  .setup {
    margin-bottom: var(--space-section);
  }
  .columns {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 19rem), 1fr));
    gap: var(--space-section);
    padding: var(--space-2) 0;
  }
  section {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: var(--space-3);
    min-width: 0;
  }
  h3,
  h4,
  p {
    margin: 0;
  }
  .notice {
    margin-bottom: var(--space-2);
  }
  .muted,
  small {
    color: var(--color-ink-muted);
  }
  .item {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    padding: var(--space-3);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-control);
    overflow-wrap: anywhere;
  }
  .item ul {
    margin: 0;
    padding-left: var(--space-3);
  }
  code {
    padding: var(--space-2);
    background: var(--color-raised);
    user-select: all;
    overflow-wrap: anywhere;
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }
  .name {
    display: flex;
    flex-direction: column;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .problem {
    color: var(--color-danger);
  }
</style>
