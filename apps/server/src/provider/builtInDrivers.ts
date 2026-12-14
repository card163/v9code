import type { AntigravityDriverEnv } from "./Drivers/AntigravityDriver.ts";
import type { ClaudeDriverEnv } from "./Drivers/ClaudeDriver.ts";
import type { CodexDriverEnv } from "./Drivers/CodexDriver.ts";
import type { CursorDriverEnv } from "@t3tools/provider-cursor/server";
import type { FxDriverEnv } from "@t3tools/provider-fx/server";
import type { OpenCodeDriverEnv } from "@t3tools/provider-opencode/server";
import type { MuseDriverEnv } from "@t3tools/provider-muse/server";
import type { PiDriverEnv } from "@t3tools/provider-pi/server";
import type { KiroDriverEnv } from "@t3tools/provider-kiro/server";
import {
  AcpRegistryDriver,
  type AcpRegistryDriverEnv,
} from "@t3tools/provider-acp-registry/server";
import type {
  AnyProviderDriver,
  ProviderUsageReaderEnv,
} from "@t3tools/provider-core/server/driver";

// Provider runtime services stay in the environment type: shared layers still require them.
export type BuiltInDriversEnv =
  | AcpRegistryDriverEnv
  | AntigravityDriverEnv
  | ClaudeDriverEnv
  | CodexDriverEnv
  | CursorDriverEnv
  | FxDriverEnv
  | KiroDriverEnv
  | OpenCodeDriverEnv
  | PiDriverEnv
  | MuseDriverEnv;

// V9 Code reaches every agent through a token-protected ACP proxy.
export const BUILT_IN_DRIVERS: ReadonlyArray<AnyProviderDriver<BuiltInDriversEnv>> = [
  AcpRegistryDriver,
];

export type BuiltInUsageReadersEnv = ProviderUsageReaderEnv<typeof AcpRegistryDriver>;

export const BUILT_IN_USAGE_DRIVERS: ReadonlyArray<
  AnyProviderDriver<BuiltInDriversEnv, BuiltInUsageReadersEnv>
> = [];
