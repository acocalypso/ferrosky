<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Targets: find one, see tonight, move the mount there. The choice lives in the address. */
  import { untrack } from "svelte";
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDec, formatNumber, formatRa } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { navigate, route } from "$core/router.svelte";
  import { isDefaultSite } from "$core/site";
  import { session } from "$core/session.svelte";
  import { Card, ErrorState, List, Skeleton } from "$ui";
  import FromFile from "./FromFile.svelte";
  import Detail from "./Detail.svelte";
  import { altAz, horizonAt, nightOver, visibility, type Site } from "./logic";
  import { motion } from "./motion.svelte";
  import MotionPanel from "./MotionPanel.svelte";
  import Search from "./Search.svelte";
  import Solve from "./Solve.svelte";
  import type { Target } from "./target";
  import Tonight from "./Tonight.svelte";

  const night = resource(async (signal) => {
    const data = await unwrap(api.GET("/night", { signal }));
    if (!nightOver(data, Date.now())) return data;
    // After sunrise "tonight" is the next night.
    const at = new Date(Date.parse(data.windowEnd) + 3_600_000).toISOString();
    return unwrap(api.GET("/night", { params: { query: { at } }, signal }));
  }, { topics: ["profile.activated", "settings.changed"] });
  const siteData = resource((signal) => unwrap(api.GET("/site", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });
  const clockData = resource((signal) => unwrap(api.GET("/system/time", { signal })));
  const favorites = resource((signal) => unwrap(api.GET("/targets", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });
  type MountState = Schemas["DeviceStateDto_MountCapabilitiesDto_MountStatusDto"];
  const device = async (kind: "mount" | "camera", signal: AbortSignal) =>
    (await unwrap(api.GET("/devices/{kind}", { params: { path: { kind } }, signal }))) as unknown as MountState;
  const mount = resource((signal) => device("mount", signal), {
    topics: ["device.state", "device.connected", "device.disconnected", "device.faulted"],
    reduce: (data, event) => {
      if (event.data.kind !== "mount") return data;
      if (event.topic !== "device.state" || event.data.connected !== data.connected) return undefined;
      return { ...data, status: event.data.status as MountState["status"] };
    },
  });
  const camera = resource((signal) => device("camera", signal), {
    topics: ["device.connected", "device.disconnected", "device.faulted"],
  });
  const solvers = resource((signal) => unwrap(api.GET("/platesolve/solvers", { signal })), {
    topics: ["platesolve.solversChanged"],
  });
  const jobs = resource(
    async (signal) => (await unwrap(api.GET("/jobs", { params: { query: { state: "running" } }, signal }))).items,
    { topics: ["job.created", "job.finished"] },
  );
  const sequence = resource((signal) => unwrap(api.GET("/sequencer/state", { signal })), {
    topics: ["sequence.state"],
    reduce: (data, event) => ({
      ...data,
      status: (event.data as unknown as Schemas["SequenceRunEvent"]).status,
    }),
  });

  // A slew started before a reload or on another client.
  $effect(() => {
    if (jobs.data) untrack(() => void motion.adopt().catch(() => {}));
  });

  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(timer);
  });
  $effect(() => {
    const end = night.data?.windowEnd;
    if (end && now > Date.parse(end)) untrack(() => void night.reload());
  });

  const zone = $derived(clockData.data?.timezone ?? null);
  const site = $derived.by((): Site | null => {
    const data = siteData.data;
    return data ? { latitudeDeg: data.latitudeDeg ?? 0, longitudeDeg: data.longitudeDeg ?? 0, horizon: data.horizon ?? [] } : null;
  });
  const siteInfo = $derived(
    siteData.data
      ? {
          name: siteData.data.name ?? "",
          isDefault: isDefaultSite(siteData.data),
        }
      : null,
  );

  const objectId = $derived(route.query.get("obj"));
  const favoriteId = $derived(route.query.get("fav"));
  let object = $state.raw<Schemas["CatalogObjectDto"] | null>(null);
  let objectFailure = $state("");

  const favorite = $derived(favorites.data?.find((f) => f.id === favoriteId));
  const wantedObject = $derived(objectId ?? favorite?.catalogObjectId ?? null);

  $effect(() => {
    const id = wantedObject;
    objectFailure = "";
    if (!id || untrack(() => object?.id) === id) return;
    const controller = new AbortController();
    unwrap(api.GET("/catalog/objects/{id}", { params: { path: { id } }, signal: controller.signal })).then(
      (answer) => (object = answer),
      (error: unknown) => {
        if (!controller.signal.aborted) objectFailure = problemText(error);
      },
    );
    return () => controller.abort();
  });

  /** The saved copy of what is shown, so it is not saved twice. */
  const savedAs = (raDeg: number, decDeg: number) =>
    favorites.data?.find((f) => Math.abs(f.raDeg - raDeg) < 1e-6 && Math.abs(f.decDeg - decDeg) < 1e-6);

  const keep = (favorite: Schemas["TargetFavorite"] | undefined) =>
    favorite ? { favorite, rotationDeg: favorite.rotationDeg } : {};

  const target = $derived.by((): Target | null => {
    const found = object && object.id === wantedObject ? object : null;
    if (favoriteId) {
      if (!favorite) return null;
      return {
        key: `fav:${favorite.id}`,
        name: favorite.name,
        raDeg: favorite.raDeg,
        decDeg: favorite.decDeg,
        rotationDeg: favorite.rotationDeg,
        favorite,
        // A moved copy (a mosaic panel) is not where the catalogue object is.
        ...(found?.coordinates && Math.abs(found.coordinates.decDeg - favorite.decDeg) < 0.05
          ? { object: found, catalogId: found.id }
          : {}),
      };
    }
    if (objectId) {
      if (!found?.coordinates) return null;
      return {
        key: `obj:${found.id}`,
        name: found.name,
        raDeg: found.coordinates.raDeg,
        decDeg: found.coordinates.decDeg,
        object: found,
        catalogId: found.id,
        ...keep(savedAs(found.coordinates.raDeg, found.coordinates.decDeg)),
      };
    }
    const raDeg = Number(route.query.get("ra") ?? NaN);
    const decDeg = Number(route.query.get("dec") ?? NaN);
    if (!(raDeg >= 0 && raDeg < 360 && Math.abs(decDeg) <= 90)) return null;
    const name = route.query.get("name") || `${formatRa(raDeg)} ${formatDec(decDeg)}`;
    const rot = Number(route.query.get("rot") ?? NaN);
    const turned = rot >= 0 && rot < 360 ? { rotationDeg: rot } : {};
    return { key: `at:${raDeg},${decDeg},${name}`, name, raDeg, decDeg, ...turned, ...keep(savedAs(raDeg, decDeg)) };
  });
  const picked = $derived(Boolean(objectId || favoriteId || route.query.has("ra")));

  const base = $derived(
    session.phase !== "online" ? t("targets.why.offline") : !session.can("control") ? t("targets.why.scope") : undefined,
  );
  const connected = $derived(mount.data?.connected === true);
  const parked = $derived(mount.data?.status?.atPark === true);
  const sequenceRunning = $derived(sequence.data?.status === "running");
  const busy = $derived(
    Boolean(motion.current?.run.running || jobs.data?.some((j) => j.resources.includes("mount"))),
  );
  const mountState = $derived({
    online: session.phase === "online",
    control: session.can("control"),
    connected,
    parked,
    sequence: sequenceRunning,
    busy,
  });
  const centerReason = $derived(
    solvers.data && solvers.data.configured.length === 0
      ? t("targets.why.solver")
      : camera.data?.connected !== true
        ? t("targets.why.camera")
        : undefined,
  );
  const syncReason = $derived(
    base ??
      (!connected
        ? t("targets.why.mount")
        : parked
          ? t("targets.why.parked")
          : sequenceRunning
            ? t("targets.why.sequence")
            : mount.data?.capabilities?.canSync !== true
              ? t("targets.why.noSync")
              : undefined),
  );

  function upNow(favorite: Schemas["TargetFavorite"]) {
    if (!site) return "";
    const { altitudeDeg, azimuthDeg } = altAz(favorite, site, now);
    const seen = visibility({ altitudeDeg, horizonDeg: horizonAt(site.horizon, azimuthDeg) });
    return `${t(`targets.seen.${seen}`)}, ${formatNumber(altitudeDeg, 0)}°`;
  }
</script>

<div class={["targets", { picked }]}>
  <div class="motion"><MotionPanel disabledReason={base} /></div>

  <div class="find">
    <Search
      selected={objectId}
      onobject={(o) => navigate(`/targets?obj=${encodeURIComponent(o.id)}`)}
      onposition={(p, name) => navigate(`/targets?${new URLSearchParams({ ra: String(p.raDeg), dec: String(p.decDeg), name })}`)}
    />
    {#if !picked}
      <Card title={t("targets.file")}><FromFile disabledReason={base} /></Card>
    {/if}
    <Card title={t("targets.saved")}>
      {#if favorites.data}
        <div class="saved">
          <List label={t("targets.saved")} items={favorites.data} key={(f) => f.id} selected={favoriteId} onselect={(f) => navigate(`/targets?fav=${f.id}`)}>
            {#snippet row(item)}
              <span class="name">{item.name}</span>
              <span class="meta">{upNow(item)}</span>
            {/snippet}
            {#snippet empty()}<p>{t("targets.saved.empty")}</p>{/snippet}
          </List>
        </div>
      {:else if favorites.error}
        <ErrorState title={t("targets.saved.failed")} message={problemText(favorites.error)} retryLabel={t("targets.retry")} onretry={() => void favorites.reload()} />
      {:else}
        <Skeleton label={t("targets.loading")} lines={2} />
      {/if}
    </Card>
  </div>

  <div class="side">
    {#if picked}
      {#if target}
        <Detail {target} night={night.data} {zone} {now} mount={mountState} {centerReason} writeReason={base} />
      {:else if objectFailure || (favoriteId && favorites.data && !favorite)}
        <ErrorState title={t("targets.notFound")} message={objectFailure || t("targets.notFoundDetail")} retryLabel={t("targets.back")} onretry={() => navigate("/targets")} />
      {:else if object && object.id === wantedObject && !object.coordinates}
        <ErrorState title={t("targets.noCoordinates")} message={object.name} retryLabel={t("targets.back")} onretry={() => navigate("/targets")} />
      {:else}
        <Skeleton label={t("targets.loading")} lines={6} />
      {/if}
    {/if}
    <Tonight {night} {zone} {now} site={siteInfo} />
    <Solve disabledReason={base} {syncReason} {target} {zone} />
  </div>
</div>

<style>
  .targets {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-section);
    align-items: start;
    min-width: 0;
  }
  .motion {
    grid-column: 1 / -1;
  }
  .motion:empty {
    display: none;
  }
  .find,
  .side {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    min-width: 0;
  }
  .picked .find {
    display: none;
  }
  .saved {
    max-height: 20rem;
    overflow-y: auto;
  }
  .name {
    display: block;
    font-weight: var(--weight-strong);
  }
  .meta {
    display: block;
    font-size: var(--text-caption);
  }
  @media (min-width: 900px) {
    .targets {
      grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
    }
    .picked .find {
      display: flex;
    }
    .picked .side :global(.back) {
      display: none;
    }
  }
</style>
