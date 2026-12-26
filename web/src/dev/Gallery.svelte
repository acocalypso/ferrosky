<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Every $ui component in every state. Development builds only. */
  import {
    Badge,
    Button,
    Card,
    Dialog,
    DirectionPad,
    EmptyState,
    ErrorState,
    Histogram,
    Icon,
    IconButton,
    icons,
    ImageView,
    LineChart,
    List,
    NumberInput,
    ProgressBar,
    Segmented,
    Select,
    Skeleton,
    Slider,
    Stat,
    Switch,
    Tabs,
    TextInput,
    Toaster,
    confirm,
    toast,
    type IconName,
  } from "$ui/index";

  let theme = $state("dark");
  let brightness = $state(1);
  let dialogOpen = $state(false);
  let dialogBusy = $state(false);
  let number = $state<number | null>(2.5);
  let text = $state("M 31 Andromeda Galaxy with a very long target name that has to wrap or scroll");
  let choice = $state("ha");
  let segment = $state("light");
  let tab = $state("status");
  let on = $state(true);
  let gain = $state(120);
  let held = $state("-");
  let selected = $state<string | number | null>("a");

  $effect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.style.setProperty("--night-brightness", String(brightness));
  });

  const names = Object.keys(icons) as IconName[];
  const filters = [
    { value: "l", label: "Luminance" },
    { value: "ha", label: "H-alpha 3 nm (Astronomik MaxFR)" },
    { value: "o3", label: "OIII", disabled: true },
  ];
  const images = [
    { id: "a", name: "M31_Light_L_120s_0001.fits", info: "HFR 2.31, 812 stars" },
    { id: "b", name: "NGC7000_Light_Ha_300s_-10C_gain120_2026-12-22_0042.fits", info: "HFR 3.02" },
  ];
  const x = Array.from({ length: 60 }, (_, i) => i);
  const series = [
    { label: "RA", values: x.map((i) => Math.sin(i / 5) * 0.8) },
    { label: "Dec", values: x.map((i) => Math.cos(i / 7) * 0.5) },
  ];
  const bins = Array.from({ length: 128 }, (_, i) => 4000 * Math.exp(-(((i - 30) / 9) ** 2)) + 3);

  // A test picture with blue, green and white parts, which the night theme must turn red.
  function picture(): HTMLCanvasElement {
    const canvas = document.createElement("canvas");
    canvas.width = 640;
    canvas.height = 420;
    const context = canvas.getContext("2d");
    if (context) {
      context.fillStyle = "#101830";
      context.fillRect(0, 0, 640, 420);
      context.fillStyle = "#40c060";
      context.fillRect(60, 60, 120, 80);
      context.fillStyle = "#4080ff";
      context.fillRect(420, 260, 140, 90);
      context.fillStyle = "#ffffff";
      for (let i = 0; i < 90; i += 1) {
        context.beginPath();
        context.arc((i * 137) % 640, (i * 251) % 420, 1 + (i % 4), 0, Math.PI * 2);
        context.fill();
      }
    }
    return canvas;
  }
  const source = picture();

  async function ask() {
    const answer = await confirm({
      title: "Delete 12 images?",
      message: "The files are removed from the Pi. This cannot be undone.",
      confirmLabel: "Delete 12 images",
      cancelLabel: "Keep them",
      closeLabel: "Close",
      danger: true,
    });
    toast({ text: answer ? "Deleted" : "Kept", tone: answer ? "success" : "info" });
  }
</script>

<main>
  <h1>Ferrosky $ui gallery</h1>
  <Segmented
    label="Theme"
    bind:value={theme}
    options={[
      { value: "day", label: "Day", icon: "day" },
      { value: "dark", label: "Dark" },
      { value: "night", label: "Night", icon: "night" },
    ]}
  />
  <Slider label="Night brightness" bind:value={brightness} min={0.3} max={1} step={0.1} />

  <Card title="Buttons">
    <div class="row">
      <Button variant="primary" icon="play">Start sequence</Button>
      <Button>Secondary</Button>
      <Button variant="danger" icon="stop">Stop</Button>
      <Button variant="ghost">Ghost</Button>
      <Button busy>Connecting</Button>
      <Button disabled>Disabled</Button>
      <Button disabledReason="Connect the mount first.">Park (tap for reason)</Button>
      <Button variant="primary">Teleskopausrichtung wiederherstellen und Nachführung starten</Button>
    </div>
    <div class="row">
      <IconButton icon="settings" label="Settings" />
      <IconButton icon="night" label="Night mode" pressed />
      <IconButton icon="connect" label="Connect" busy />
      <IconButton icon="park" label="Park" disabledReason="No mount." />
    </div>
  </Card>

  <Card title="Inputs">
    <div class="grid">
      <NumberInput label="Exposure" unit="s" bind:value={number} min={0} max={3600} invalidText="Enter a number." rangeText="0 to 3600 s." help="Decimal comma or point." />
      <NumberInput label="Gain" value={null} invalidText="Enter a number." error="The camera rejected this value." />
      <TextInput label="Target name" bind:value={text} />
      <TextInput label="Host" placeholder="ferrosky.local" disabledReason="Set by the daemon." />
      <TextInput label="Read only" value="Omegon 533" readonly />
      <Select label="Filter" options={filters} bind:value={choice} placeholder="Choose a filter" closeLabel="Close" emptyText="No filters" searchLabel="Search filters" />
      <Select label="Empty select" options={[]} placeholder="Choose a profile" closeLabel="Close" emptyText="No profiles yet" error="Choose a profile." />
      <Segmented label="Frame type" bind:value={segment} options={[{ value: "light", label: "Light" }, { value: "dark", label: "Dark" }, { value: "flat", label: "Flat" }, { value: "bias", label: "Bias", disabled: true }]} />
      <Switch label="Cooling" bind:checked={on} onLabel="On" offLabel="Off" />
      <Switch label="Dew heater" checked={false} onLabel="On" offLabel="Off" disabledReason="This camera has no heater." />
      <Slider label="Gain" bind:value={gain} max={500} />
      <Slider label="Offset" value={30} disabled />
    </div>
  </Card>

  <Card title="Status">
    <div class="row">
      <Badge label="Idle" />
      <Badge label="Info" tone="info" />
      <Badge label="Connected" tone="success" />
      <Badge label="Cooling" tone="warning" />
      <Badge label="Error" tone="danger" />
      <Badge label="Answer needed" tone="attention" />
    </div>
    <div class="grid">
      <Stat label="Sensor temperature" value="-10.0" unit="°C" />
      <Stat label="Guiding RMS" value={1.84} unit="arcsec" tone="warning" hint="Above 1.5" />
      <Stat label="HFR" value={null} unit="px" />
      <Stat label="Disk free" value="0.8" unit="GiB" tone="danger" />
    </div>
    <ProgressBar label="Sequence" value={12} max={40} valueText="12 of 40" />
    <ProgressBar label="Plate solving" />
    <Skeleton label="Loading images" />
  </Card>

  <Card title="Tabs">
    <Tabs label="Device" bind:selected={tab} tabs={[{ id: "status", label: "Status", icon: "info" }, { id: "settings", label: "Settings", icon: "settings" }, { id: "cooling", label: "Cooling and dew heater" }, { id: "off", label: "Disabled", disabled: true }]}>
      {#snippet children(id)}<p>Panel: {id}</p>{/snippet}
    </Tabs>
  </Card>

  <Card title="Dialogs and messages">
    <div class="row">
      <Button onclick={() => (dialogOpen = true)}>Open dialog</Button>
      <Button onclick={ask}>Confirm delete</Button>
      <Button onclick={() => toast({ text: "Image saved", tone: "success" })}>Toast</Button>
      <Button onclick={() => toast({ text: "Slew failed: the mount is parked.", tone: "danger", actionLabel: "Unpark" })}>Error toast</Button>
    </div>
  </Card>

  <Card title="States">
    <EmptyState title="No images yet" message="Start an exposure to see it here." icon="image">
      {#snippet action()}<Button variant="primary">Take an image</Button>{/snippet}
    </EmptyState>
    <ErrorState title="Images could not be loaded" message="The daemon did not answer." retryLabel="Try again" onretry={() => {}} />
  </Card>

  <Card title="List">
    <List label="Images" items={images} key={(item) => item.id} {selected} onselect={(item) => (selected = item.id)}>
      {#snippet row(item)}<div>{item.name}</div><small>{item.info}</small>{/snippet}
      {#snippet actions()}<IconButton icon="search" label="Inspect" />{/snippet}
    </List>
  </Card>

  <Card title="Direction pad">
    <p role="status">Moving: {held}</p>
    <div class="row">
      <DirectionPad label="Mount" labels={{ north: "North", south: "South", east: "East", west: "West" }} marks={{ north: "N", south: "S", east: "E", west: "W" }} onstart={(direction) => (held = direction)} onstop={() => (held = "-")}>
        {#snippet center()}<IconButton icon="stop" label="Stop" variant="danger" />{/snippet}
      </DirectionPad>
      <DirectionPad label="Mount (disabled)" labels={{ north: "North", south: "South", east: "East", west: "West" }} marks={{ north: "N", south: "S", east: "E", west: "W" }} disabledReason="The mount is not connected." onstart={() => {}} onstop={() => {}} />
    </div>
  </Card>

  <Card title="Charts">
    <LineChart summary="Guiding error, RA and Dec, last 60 samples, below 1 arcsecond." {x} {series} emptyText="No guide data" formatY={(v) => v.toFixed(1)} />
    <LineChart summary="No data" x={[]} series={[]} height={100} emptyText="No guide data" />
    <Histogram summary="Histogram, peak in the dark quarter." {bins} markers={[{ position: 0.15, label: "Black 1200" }, { position: 0.8, label: "White 52000" }]} emptyText="No image" />
  </Card>

  <Card title="Image view">
    <div class="image">
      <ImageView label="Last image" {source} labels={{ zoomIn: "Zoom in", zoomOut: "Zoom out", fit: "Fit", actualSize: "1:1" }} emptyText="No image" errorText="The image could not be read.">
        {#snippet overlay(view)}
          <svg width={view.width} height={view.height} fill="none" stroke="currentColor" stroke-width={2 / view.scale}>
            <circle cx="320" cy="210" r="40" />
          </svg>
        {/snippet}
      </ImageView>
    </div>
  </Card>

  <Card title="Icons">
    <div class="row">
      {#each names as name (name)}
        <span class="icon"><Icon {name} size={24} /><small>{name}</small></span>
      {/each}
    </div>
  </Card>
</main>

<Dialog bind:open={dialogOpen} title="Cool the camera" closeLabel="Close" busy={dialogBusy}>
  <NumberInput label="Target temperature" unit="°C" value={-10} invalidText="Enter a number." />
  <Switch label="Keep busy" bind:checked={dialogBusy} />
  {#snippet actions()}
    <Button disabled={dialogBusy} onclick={() => (dialogOpen = false)}>Cancel</Button>
    <Button variant="primary" busy={dialogBusy}>Start cooling</Button>
  {/snippet}
</Dialog>
<Toaster label="Messages" dismissLabel="Dismiss" />

<style>
  main {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    max-width: 960px;
    margin: 0 auto;
    padding: var(--space-4);
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: var(--space-3);
  }

  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 260px), 1fr));
    gap: var(--space-4);
  }

  .image {
    height: 360px;
  }

  .icon {
    display: flex;
    flex-direction: column;
    align-items: center;
    min-width: 88px;
  }
</style>
