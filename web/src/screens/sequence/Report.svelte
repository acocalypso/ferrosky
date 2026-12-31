<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One night: figures, what the time went into, the targets, the values, the frames to look at. */
  import { api, unwrap } from "$core/api";
  import { formatDateTime, formatDec, formatDuration, formatNumber, formatRa } from "$core/format";
  import { locale, problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Card, ErrorState, Icon, Skeleton, Stat } from "$ui";
  import { VALUES, valueOf } from "../capture/night";
  import { clock } from "../targets/logic";
  import { allNights, EARLIER, eventDetail, eventKey, lanes, nightSpan, ROWS, suspicion, toSummary, type Report } from "./reports";
  import ReportAltitude from "./ReportAltitude.svelte";
  import ReportCourse from "./ReportCourse.svelte";
  import ReportPicture from "./ReportPicture.svelte";
  import ReportTable from "./ReportTable.svelte";
  import ReportValues from "./ReportValues.svelte";

  interface Props {
    id: string;
    zone: string | null;
    /** Nights in the list, which can be opened. */
    known: readonly string[];
  }
  let { id, zone, known }: Props = $props();

  // A night does not change, and each one gets its own component.
  const night = resource((signal) => unwrap(api.GET("/notifications/reports/{id}", { params: { path: { id } }, signal })));
  const report = $derived(night.data);
  const details = $derived(report?.details ?? null);

  const time = (at: string) => clock(Date.parse(at), zone, locale.current);
  const day = (at: string) => formatDateTime(at, zone);
  const optional = (value: number | null | undefined, digits: number, unit = "") =>
    typeof value === "number" ? `${formatNumber(value, digits)}${unit}` : "-";
  const text = (key: string, args?: Record<string, string | number>) => t(`sequence.reports.${key}`, args);
  const targetName = (of: Report, index: number) => of.targets[index]?.name ?? text("noTarget");

  const figures = $derived.by(() => {
    if (!report) return [];
    const { autofocus: focus, guiding, totals } = report;
    const rows: { label: string; value: string; unit?: string; hint?: string }[] = [
      { label: "lights", value: formatNumber(totals.lights, 0) },
      { label: "exposure", value: formatDuration(totals.exposureS) },
    ];
    const add = (label: string, value: number | null | undefined, digits: number, unit: string) => {
      if (typeof value === "number") rows.push({ label, value: formatNumber(value, digits), unit });
    };
    add("yield", typeof details?.yieldShare === "number" ? details.yieldShare * 100 : null, 0, "%");
    add("hfrMedian", totals.medianHfrPx, 2, "px");
    add("fwhmMedian", details?.quality.fwhmPx?.median, 2, "px");
    if (guiding.unit === "arcsec" && typeof guiding.rmsTotal === "number") {
      rows.push({ label: "guiding", value: `${formatNumber(guiding.rmsTotal, 2)}″` });
    } else add("guiding", guiding.rmsTotal, 2, "px");
    if (focus.runs + focus.failed > 0) {
      const hint = focus.failed > 0 ? { hint: text("failed", { failed: focus.failed }) } : {};
      rows.push({ label: "focus", value: formatNumber(focus.runs, 0), ...hint });
    }
    return rows;
  });

  const range = $derived(details ? nightSpan(details) : null);
  const items = $derived(report && details ? details.frames.map((frame, i) => toSummary(frame, i, report)) : []);
  const values = $derived(VALUES.filter((value) => items.filter((frame) => valueOf(value, frame) !== null).length > 1));
  const suspects = $derived((details?.frames ?? []).filter((frame) => suspicion(frame) !== null));
  const noteOf = (index: string) => {
    const frame = details?.frames[Number(index)];
    const why = frame ? suspicion(frame) : null;
    return why ? text(`why.${why}`) : undefined;
  };

  function targetLine(target: NonNullable<typeof details>["targets"][number]): string {
    const parts = [text("span", { from: time(target.firstAt), to: time(target.lastAt) })];
    if (typeof target.raDeg === "number" && typeof target.decDeg === "number") {
      parts.push(text("coordinates", { ra: formatRa(target.raDeg), dec: formatDec(target.decDeg) }));
    }
    if (typeof target.positionAngleDeg === "number") {
      parts.push(text("angle", { angle: formatNumber(target.positionAngleDeg, 0) }));
    }
    return parts.join(", ");
  }
</script>

{#if night.error && !report}
  <ErrorState
    title={t("sequence.loadFailed")}
    message={problemText(night.error)}
    retryLabel={t("sequence.retry")}
    busy={night.loading}
    onretry={() => void night.reload()}
  />
{:else if !report}
  <Skeleton label={text("loading")} height={320} />
{:else}
  <Card title={text("figures")}>
    <p class="muted">
      {text("head", {
        from: day(report.openedAt),
        to: time(report.closedAt),
        length: formatDuration((Date.parse(report.closedAt) - Date.parse(report.openedAt)) / 1000),
        reason: text(`reason.${report.closeReason}`),
      })}
    </p>
    {#if report.sequenceError}<p class="problem"><Icon name="alert" /><span>{report.sequenceError}</span></p>{/if}
    <div class="figures">
      {#each figures as { label, ...figure } (label)}
        <Stat label={text(label)} {...figure} />
      {/each}
    </div>
    {#if !details}<p class="muted">{text("old")}</p>{/if}
  </Card>

  {#if details && range}
    <Card title={text("course")}>
      <ReportCourse
        lanes={lanes(report, details)}
        {range}
        {zone}
        nameOf={(lane) => (lane.target === null ? text(`use.${lane.use}`) : targetName(report, lane.target))}
      />
    </Card>
  {/if}

  {#each report.targets as target, index (index)}
    {const more = $derived(details?.targets[index])}
    {const name = $derived(targetName(report, index))}
    <Card title={name}>
      {#if more}
        <p class="muted">{targetLine(more)}</p>
        {#if more.picture || more.altitude.length > 1}
          <div class="pair">
            {#if more.picture}<ReportPicture path="/notifications/reports/{id}/pictures/{index}" {name} />{/if}
            {#if more.altitude.length > 1}<ReportAltitude target={more} {zone} />{/if}
          </div>
        {/if}
      {/if}
      <div class="pair">
        <div>
          <ReportTable
            label={text("filters", { target: name })}
            columns={[
              { head: text("filter") },
              { head: text("frames"), number: true },
              { head: text("exposure"), number: true },
              { head: text("hfr"), number: true },
              { head: text("stars"), number: true },
              { head: text("all"), number: true },
            ]}
            rows={target.filters.map((filter) => {
              const all = more ? allNights(more.totalByFilter, filter.filter) : null;
              return [
                filter.filter ?? "-",
                formatNumber(filter.frames, 0),
                formatDuration(filter.exposureS),
                optional(filter.medianHfrPx, 2, " px"),
                optional(filter.medianStars, 0),
                all === null ? "-" : formatDuration(all),
              ];
            })}
            total={[
              text("total"),
              formatNumber(target.frames, 0),
              formatDuration(target.exposureS),
              "",
              "",
              more ? formatDuration(more.totalExposureS) : "-",
            ]}
          />
        </div>
        {#if more && more.history.length > 0}
          <div>
            <h3>{text("earlier")}</h3>
            <ReportTable
              label={text("earlierOf", { target: name })}
              columns={[
                { head: text("night") },
                { head: text("frames"), number: true },
                { head: text("exposure"), number: true },
                { head: text("hfr"), number: true },
              ]}
              rows={more.history.slice(0, EARLIER).map((earlier) => [
                known.includes(earlier.reportId)
                  ? { text: day(earlier.openedAt), href: `#/sequence/reports?id=${earlier.reportId}` }
                  : day(earlier.openedAt),
                formatNumber(earlier.frames, 0),
                formatDuration(earlier.exposureS),
                optional(earlier.medianHfrPx, 2, " px"),
              ])}
            />
          </div>
        {/if}
      </div>
    </Card>
  {/each}

  {#if values.length > 0}
    <Card title={text("values")}><ReportValues {items} {values} {zone} {noteOf} /></Card>
  {/if}

  {#if details && details.frames.length > 0}
    <Card title={text("suspects")}>
      {#if suspects.length === 0}
        <p class="good"><Icon name="check" /><span>{text("suspectsNone")}</span></p>
      {:else}
        <p class="muted">{text("suspectsHint")}</p>
        <ReportTable
          label={text("suspects")}
          columns={[
            { head: text("time") },
            { head: text("target"), wrap: true },
            { head: text("filter") },
            { head: text("hfr"), number: true },
            { head: text("stars"), number: true },
            { head: text("why") },
          ]}
          rows={suspects.map((frame) => [
            time(frame.at),
            targetName(report, frame.target),
            frame.filter ?? "-",
            optional(frame.hfrPx, 2, " px"),
            optional(frame.stars, 0),
            text(`why.${suspicion(frame)}`),
          ])}
        />
      {/if}
    </Card>
  {/if}

  {#if report.timeline.length > 0}
    <Card title={text("events")}>
      <ul>
        {#each report.timeline.slice(0, ROWS) as event, i (i)}
          <li><span class="tabular">{time(event.at)}</span><span>{[text(eventKey(event)), eventDetail(event)].filter(Boolean).join(": ")}</span></li>
        {/each}
      </ul>
      {#if report.timeline.length > ROWS}
        <p class="muted">{text("more", { count: report.timeline.length - ROWS })}</p>
      {/if}
    </Card>
  {/if}

  {#if details && details.devices.length > 0}
    <Card title={text("devices")}>
      {#if details.profile}<p class="muted">{text("profile", { name: details.profile })}</p>{/if}
      <p>{details.devices.map((device) => device.name).join(", ")}</p>
    </Card>
  {/if}
{/if}

<style>
  p,
  li {
    overflow-wrap: anywhere;
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .problem,
  .good {
    display: flex;
    gap: var(--space-2);
  }

  .problem {
    color: var(--color-danger);
    font-weight: var(--weight-strong);
  }

  .good {
    color: var(--color-success);
  }

  .figures {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3) var(--space-6);
  }

  /* Picture and curve, filters and earlier nights: beside each other where there is room. */
  .pair {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 24rem), 1fr));
    gap: var(--space-section) var(--space-6);
    align-items: start;
  }

  .pair > div {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }

  ul {
    list-style: none;
  }

  li {
    display: flex;
    gap: var(--space-3);
    padding-block: var(--space-1);
  }

  li span + span {
    min-width: 0;
  }
</style>
