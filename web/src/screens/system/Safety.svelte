<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Observatory state, "open" and "secure". Stop is in the shell. */
  import { ApiProblem, api, unwrap, type Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { problemText, reasonText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Card, ProgressBar, Stat, Switch, confirm } from "$ui";
  import { blocked, fail, known } from "./common";
  import Load from "./Load.svelte";
  import { missingRoute } from "./logic";

  type Job = Schemas["Job"];
  type Step = Schemas["ObservatoryStep"];
  type Status = Record<string, unknown> | null | undefined;

  const PATHS = {
    mount: "mount",
    dome: "dome",
    flatDevice: "flat-device",
    camera: "camera",
    safetyMonitor: "safety-monitor",
  } as const;
  type Kind = keyof typeof PATHS;
  type Devices = Partial<Record<Kind, { connected: boolean; status?: Status; capabilities?: Status }>>;

  const devices = resource<Devices>(
    async (signal) =>
      Object.fromEntries(
        await Promise.all(
          Object.entries(PATHS).map(async ([kind, path]) => {
            const state = await unwrap(api.GET("/devices/{kind}", { params: { path: { kind: path } }, signal }));
            return [kind, state] as const;
          }),
        ),
      ) as unknown as Devices,
    {
      topics: ["device.state", "device.connected", "device.disconnected", "device.faulted", "profile.activated"],
      reduce: (data, event) => {
        if (event.topic === "profile.activated") return undefined;
        const kind = event.data.kind as Kind;
        if (!(kind in PATHS)) return data;
        if (event.topic !== "device.state" || event.data.connected !== data[kind]?.connected) return undefined;
        return { ...data, [kind]: { ...data[kind], status: event.data.status as Status } };
      },
    },
  );
  const guider = resource<Schemas["GuiderStateDto"]>(
    (signal) => unwrap(api.GET("/guider/state", { signal })),
    { topics: ["guider.state"], reduce: (_, e) => e.data as unknown as Schemas["GuiderStateDto"] },
  );

  /** The newest job of a kind, whoever started it. */
  const newest = (kind: "observatory.open" | "observatory.secure") => resource<Job | null>(
    async (signal) =>
      (await unwrap(api.GET("/jobs", { params: { query: { kind, limit: 1 } }, signal })))
        .items[0] ?? null,
    {
      topics: ["job.created", "job.progress", "job.finished"],
      reduce: (job, event) => {
        if (event.topic === "job.progress") {
          return job && event.data.id === job.id && running(job)
            ? { ...job, progress: event.data.progress as Job["progress"] }
            : job;
        }
        if (event.data.kind !== kind) return job;
        if (event.topic === "job.created" && job?.id === event.data.id) return job;
        return event.data as unknown as Job;
      },
    },
  );
  const running = (job: Job | null | undefined) => job?.state === "running" || job?.state === "queued";

  const flag = (status: Status, key: string) => status?.[key] === true;
  const secure = newest("observatory.secure");
  const open = newest("observatory.open");

  let warm = $state(false);
  let starting = $state(false);
  let missing = $state(false);
  const busy = $derived(starting || running(secure.data));

  let follow = $state(true);
  let cool = $state(false);
  let opening = $state(false);
  let openMissing = $state(false);
  const openBusy = $derived(opening || running(open.data));
  const canFollow = $derived(
    Boolean(devices.data?.mount?.connected && devices.data.dome?.connected && flag(devices.data.dome.capabilities, "canSlew")),
  );
  const canCool = $derived(
    Boolean(devices.data?.camera?.connected && flag(devices.data.camera.capabilities, "canSetTemperature")),
  );
  const nothing = $derived(
    Boolean(devices.data && !(["mount", "dome", "flatDevice", "camera"] as const).some((kind) => devices.data?.[kind]?.connected)),
  );
  const openReason = $derived(
    blocked("control") ??
      (nothing ? t("system.open.nothing") : running(secure.data) ? t("system.open.securing") : undefined),
  );

  async function startOpen() {
    const ok = await confirm({
      title: t("system.open.confirmTitle"),
      message: t("system.open.confirm"),
      confirmLabel: t("system.open.open"),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
    });
    if (!ok) return;
    opening = true;
    try {
      await unwrap(api.POST("/observatory/open", { body: { followDome: canFollow && follow, coolCamera: canCool && cool } }));
      await open.reload();
    } catch (error) {
      if (error instanceof ApiProblem && missingRoute(error)) openMissing = true;
      else fail(error);
    } finally {
      opening = false;
    }
  }

  async function start() {
    const ok = await confirm({
      title: t("system.safety.confirmTitle"),
      message: t(warm ? "system.safety.confirmWarm" : "system.safety.confirm"),
      confirmLabel: t("system.safety.secure"),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (!ok) return;
    starting = true;
    try {
      await unwrap(api.POST("/observatory/secure", { body: { warmCamera: warm } }));
      await secure.reload();
    } catch (error) {
      if (error instanceof ApiProblem && missingRoute(error)) missing = true;
      else fail(error);
    } finally {
      starting = false;
    }
  }

  const steps = (job: Job) =>
    ((job.result as { steps?: Step[] } | null)?.steps ??
      (job.error as { steps?: Step[] } | null)?.steps ??
      []) as Step[];
  const stepName = (step: string) => known(`system.safety.step.${step}`, step);
  /** The daemon names the failed steps by id. */
  function reason(job: Job): string {
    const problem = ApiProblem.from(job.error?.status ?? 500, job.error);
    if (problem.args?.steps) problem.args.steps = problem.args.steps.split(", ").map(stepName).join(", ");
    return problemText(problem);
  }
  function message(text: string | null | undefined): string {
    if (!text) return t("system.job.working");
    // The warm-up adds the temperature it has reached.
    const warming = /^warming the camera: (-?[\d.]+) °C$/.exec(text);
    if (warming) return t("system.safety.progress.warmingAt", { temperature: formatNumber(Number(warming[1]), 1) });
    return known(`system.safety.progress.${text}`, text);
  }
  const stepTone = { done: "success", skipped: "neutral", failed: "danger" } as const;

  const cooler = (status: Status) => t(flag(status, "coolerOn") ? "system.safety.coolerOn" : "system.safety.coolerOff");
  function value(kind: Kind, status: Status): string {
    if (kind === "mount") {
      return t(flag(status, "atPark") ? "system.safety.parked" : flag(status, "slewing") ? "system.safety.slewing" : flag(status, "tracking") ? "system.safety.tracking" : "system.safety.unparked");
    }
    if (kind === "dome") {
      const shutter = status?.shutter as string | null | undefined;
      return shutter ? known(`system.safety.shutter.${shutter}`, shutter) : t("system.safety.noShutter");
    }
    if (kind === "flatDevice") {
      const cover = status?.cover as string | null | undefined;
      return cover ? known(`system.safety.shutter.${cover}`, cover) : t("system.safety.noCover");
    }
    if (kind === "camera") {
      const temperature = status?.temperatureC as number | null | undefined;
      return temperature == null ? cooler(status) : `${formatNumber(temperature, 1)} °C`;
    }
    const safe = status?.safe;
    return t(safe === true ? "system.safety.safe" : safe === false ? "system.safety.unsafe" : "system.safety.unknown");
  }
</script>

{#snippet outcome(job: Job, result: "system.open.result" | "system.safety.result")}
  {#if running(job)}
    <ProgressBar
      label={message(job.progress.message)}
      value={job.progress.fraction}
      valueText={job.progress.fraction == null ? undefined : `${formatNumber(job.progress.fraction * 100, 0)} %`}
    />
  {:else}
    <h4>{known(`${result}.${job.state}`, job.state)}</h4>
    {#if job.state === "failed"}
      <p class="problem">{reason(job)}</p>
    {/if}
    <ul>
      {#each steps(job) as step, index (index)}
        <li>
          <span class="step">
            <strong>{stepName(step.step)}</strong>
            <Badge label={t(`system.safety.status.${step.status}`)} tone={stepTone[step.status]} />
          </span>
          {#if step.status === "failed"}<span>{reasonText(step.reason, step.reasonArgs, step.message)}</span>{/if}
        </li>
      {/each}
    </ul>
  {/if}
{/snippet}

<div class="grid">
  <Card title={t("system.safety.secureTitle")} level={3}>
    <Button variant="danger" block busy={busy} disabledReason={blocked("control")} onclick={() => void start()}>
      {t("system.safety.secure")}
    </Button>
    <Switch label={t("system.safety.warm")} bind:checked={warm} disabled={busy} />
    <p>{t("system.safety.what")}</p>
    {#if missing}<p role="alert" class="problem">{t("system.safety.missing")}</p>{/if}
    <div aria-live="polite">
      {#if secure.data}{@render outcome(secure.data, "system.safety.result")}{/if}
    </div>
  </Card>

  <Card title={t("system.open.title")} level={3}>
    <Button variant="primary" block busy={openBusy} disabledReason={openReason} onclick={() => void startOpen()}>
      {t("system.open.open")}
    </Button>
    {#if canFollow}<Switch label={t("system.open.follow")} bind:checked={follow} disabled={openBusy} />{/if}
    {#if canCool}<Switch label={t("system.open.cool")} bind:checked={cool} disabled={openBusy} />{/if}
    <p>{t("system.open.what")}</p>
    {#if openMissing}<p role="alert" class="problem">{t("system.open.missing")}</p>{/if}
    <div aria-live="polite">
      {#if open.data}{@render outcome(open.data, "system.open.result")}{/if}
    </div>
  </Card>

  <Card title={t("system.safety.state")} level={3}>
    <Load res={devices}>
      {#snippet children(data)}
        <div class="stats">
          {#each Object.keys(PATHS) as Kind[] as kind (kind)}
            {const device = $derived(data[kind])}
            <Stat
              label={t(`system.safety.device.${kind}`)}
              value={device?.connected ? value(kind, device.status) : t("system.safety.notConnected")}
              hint={kind === "camera" && device?.connected && device.status?.temperatureC != null ? cooler(device.status) : undefined}
              tone={kind === "safetyMonitor" && device?.status?.safe === false ? "danger" : "neutral"}
            />
          {/each}
          <Stat
            label={t("system.safety.device.guider")}
            value={guider.data ? known(`shell.guider.${guider.data.state}`, guider.data.state) : null}
          />
        </div>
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

  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(8rem, 1fr));
    gap: var(--space-3);
  }

  ul {
    list-style: none;
  }

  li {
    display: flex;
    flex-direction: column;
    padding-block: var(--space-2);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    overflow-wrap: anywhere;
  }

  .step {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: var(--space-2);
  }

  .problem {
    color: var(--color-danger);
    overflow-wrap: anywhere;
  }
</style>
