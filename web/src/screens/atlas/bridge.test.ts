// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const image = vi.hoisted(() => vi.fn());
vi.mock("$core/api", async (original) => ({ ...(await original<typeof import("$core/api")>()), image }));

import { ApiProblem } from "$core/api";
import { apiPath, atlasFetch, AtlasImage, landscapeUrl, ORIGIN, surveyUrl } from "./bridge";

beforeEach(() => {
  image.mockReset();
  URL.createObjectURL = vi.fn(() => "blob:picture");
  URL.revokeObjectURL = vi.fn();
});
afterEach(() => vi.restoreAllMocks());

const problem = (status: number) => new ApiProblem(status);

describe("apiPath", () => {
  it("maps the pictures of the atlas to routes of the daemon", () => {
    expect(apiPath(`${surveyUrl("dss2-color")}/Norder4/Dir0/Npix123.jpg`)).toBe("/surveys/dss2-color/tiles/4/0/123.jpg");
    expect(apiPath(`${surveyUrl("dss2-color")}/Norder3/Allsky.jpg`)).toBe("/surveys/dss2-color/allsky");
    expect(apiPath(`${landscapeUrl("custom")}/properties`)).toBe("/landscapes/custom/properties");
    expect(apiPath(`${landscapeUrl("touchnstars")}/Norder0/Dir0/Npix7.png`)).toBe("/landscapes/touchnstars/tiles/0/7");
  });

  it("knows nothing else", () => {
    for (const url of ["https://alasky.cds.unistra.fr/DSS/x.jpg", `${ORIGIN}/devices/mount`, `${ORIGIN}/surveys/../config/Norder3/Allsky.jpg`, `${ORIGIN}.evil.example/surveys/a/Norder3/Allsky.jpg`]) {
      expect(apiPath(url)).toBeNull();
    }
  });
});

describe("atlasFetch", () => {
  const url = `${surveyUrl("a")}/Norder3/Allsky.jpg`;
  it("answers with the picture", async () => {
    image.mockResolvedValue(new Blob(["abc"]));
    const answer = await atlasFetch(url);
    expect(answer.ok).toBe(true);
    expect(image).toHaveBeenCalledWith("/surveys/a/allsky", undefined);
  });
  it("passes a status on, and a lost connection as a network error", async () => {
    image.mockRejectedValueOnce(problem(404));
    expect((await atlasFetch(url)).status).toBe(404);
    image.mockRejectedValueOnce(problem(0));
    await expect(atlasFetch(url)).rejects.toThrow(TypeError);
  });
  it("never leaves the daemon", async () => {
    await expect(atlasFetch("https://example.org/a.jpg")).rejects.toThrow(TypeError);
    expect(image).not.toHaveBeenCalled();
  });
});

describe("AtlasImage", () => {
  it("loads through the client and frees the blob", async () => {
    image.mockResolvedValue(new Blob(["abc"]));
    const element = new AtlasImage();
    element.src = `${surveyUrl("a")}/Norder4/Dir0/Npix1.jpg`;
    await vi.waitFor(() => expect(element.getAttribute("src")).toBe("blob:picture"));
    element.dispatchEvent(new Event("load"));
    expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:picture");
  });
  it("reports a missing picture and stays silent after a new address", async () => {
    image.mockRejectedValue(problem(404));
    const element = new AtlasImage();
    const failed = vi.fn();
    element.addEventListener("error", failed);
    element.src = `${surveyUrl("a")}/Norder4/Dir0/Npix1.jpg`;
    await vi.waitFor(() => expect(failed).toHaveBeenCalledTimes(1));
    element.src = `${surveyUrl("a")}/Norder4/Dir0/Npix2.jpg`;
    element.src = "";
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(failed).toHaveBeenCalledTimes(1);
  });
});
