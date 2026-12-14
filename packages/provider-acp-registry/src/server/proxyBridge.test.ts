import * as Schema from "effect/Schema";
import { describe, expect, it } from "@effect/vitest";

import { AcpRegistrySettings } from "../settings.ts";
import { proxyConfigured, proxySpawnFor } from "./proxyBridge.ts";

const decode = Schema.decodeSync(AcpRegistrySettings);

describe("proxyBridge", () => {
  it("defaults to the token proxy and keeps the token out of the arguments", () => {
    const settings = decode({ proxyUrl: " 10.0.0.2:8765 ", proxyAgent: "Claude" });
    expect(settings.source).toBe("proxy");
    expect(proxyConfigured(settings)).toBe(true);
    const spawn = proxySpawnFor({ ...settings, proxyToken: "secret-token-0123456789" });
    expect(spawn.args.slice(-2)).toEqual(["10.0.0.2:8765", "Claude"]);
    expect(spawn.args.join(" ")).not.toContain("secret-token");
    expect(spawn.env).toEqual({ V9_ACP_TOKEN: "secret-token-0123456789" });
  });

  it("needs an address", () => {
    expect(proxyConfigured(decode({}))).toBe(false);
  });
});
