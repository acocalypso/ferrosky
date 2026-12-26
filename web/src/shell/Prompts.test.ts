// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, FakeSocket, json, problem } from "$core/testing";
import Prompts from "./Prompts.svelte";

const prompt = (id: string, kind: string, options: string[]) => ({
  id,
  kind,
  title: `Title ${id}`,
  message: `Message ${id}`,
  options,
  state: "open",
});

const two = [
  prompt("a", "manualFilterChange", ["Done", "Abort"]),
  prompt("b", "flatCover", ["Ready", "Skip"]),
];

async function setup(answer: () => Response = () => json({}), prompts: (ReturnType<typeof prompt> & { plugin?: unknown; filter?: string; rotation?: unknown })[] = two) {
  let open = [...prompts];
  fakeSocket();
  const calls = fakeFetch(({ path }) => {
    if (path === "/prompts") return json(open);
    if (path.endsWith("/answer")) {
      open = open.filter((p) => !path.includes(`/${p.id}/`));
      return answer();
    }
    if (path === "/system/info") return json({ apiVersion: "1.0.0", instance: { name: "a" } });
    if (path === "/system/principal") return json({ scope: "control" });
    return json({});
  });
  await session.refresh();
  render(Prompts);
  return { calls, close: () => (open = []) };
}

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

describe("prompts", () => {
  it("answers one open prompt after another", async () => {
    const { calls } = await setup();
    await fireEvent.click(await screen.findByRole("button", { name: "Abort" }));
    const body = (id: string) => calls.find((c) => c.path === `/prompts/${id}/answer`)?.body;
    await waitFor(() => expect(body("a")).toEqual({ option: 1 }));
    await fireEvent.click(await screen.findByRole("button", { name: "Ready" }));
    await waitFor(() => expect(screen.queryByText("Message b")).toBeNull());
    expect(body("b")).toEqual({ option: 0 });
  });

  it("asks about a plugin in plain words and only an admin may answer", async () => {
    const plugin = {
      id: "star-counter",
      name: "Star counter",
      version: "1.1.0",
      updateFrom: "1.0.0",
      trust: "unlisted",
      scope: "read",
      permissions: { network: true, frameStream: false, devices: ["filterWheel"], routes: [] },
    };
    await setup(undefined, [{ ...prompt("p", "pluginPermissions", ["Install", "Cancel"]), plugin }]);
    expect(await screen.findByText("Update Star counter from 1.0.0 to 1.1.0?")).toBeTruthy();
    expect(screen.getByText("control these devices: filter wheel")).toBeTruthy();
    expect(screen.getByText("access the internet")).toBeTruthy();
    expect(screen.queryByText("Message p")).toBeNull();
    const update = screen.getByRole("button", { name: "Update" });
    expect(update.getAttribute("aria-disabled")).toBe("true");
  });

  it("says which filter to put in and how to turn the camera", async () => {
    const options = ["Done", "Cancel"];
    await setup(undefined, [
      { ...prompt("f", "manualFilterChange", options), filter: "Ha" },
      { ...prompt("r", "manualRotator", options), rotation: { targetDeg: 350, turnDeg: -20.04 } },
    ]);
    expect(await screen.findByText("Put the filter Ha into the light path, then confirm.")).toBeTruthy();
    await fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(
      await screen.findByText("Turn the camera 20.0° counterclockwise, to 350.0°, then confirm."),
    ).toBeTruthy();
  });

  it("moves on when somebody else was faster", async () => {
    await setup(() => problem(404));
    await fireEvent.click(await screen.findByRole("button", { name: "Done" }));
    expect(await screen.findByText("Message b")).toBeTruthy();
  });

  it("disappears when the daemon closes it", async () => {
    const { close } = await setup();
    await screen.findByText("Message a");
    FakeSocket.last.hello();
    close();
    FakeSocket.last.event(11, "prompt.closed", { id: "a" });
    await waitFor(() => expect(screen.queryByText("Message a")).toBeNull());
  });

  it("can be put aside and reopened", async () => {
    await setup();
    await screen.findByText("Message a");
    await fireEvent.click(screen.getByRole("button", { name: "Answer later" }));
    await screen.findByText("Message b");
    await fireEvent.click(screen.getByRole("button", { name: "Answer later" }));
    await fireEvent.click(await screen.findByRole("button", { name: "2 questions waiting" }));
    expect(await screen.findByText("Message a")).toBeTruthy();
  });
});
