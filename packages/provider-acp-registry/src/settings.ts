import {
  CustomModelSetting,
  SettingsSecretValue,
  TrimmedString,
  makeProviderSettingsSchema,
  secretSetting,
} from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as Schema from "effect/Schema";

export const AcpRegistryDistributionPreference = Schema.Literals(["auto", "binary", "npx", "uvx"]);
export type AcpRegistryDistributionPreference = typeof AcpRegistryDistributionPreference.Type;

export const AcpRegistrySettings = makeProviderSettingsSchema(
  {
    source: Schema.Literals(["registry", "local", "proxy"]).pipe(
      Schema.withDecodingDefault(Effect.succeed("proxy")),
      Schema.annotateKey({
        title: "Connection",
        providerSettingsForm: {
          control: "select",
          options: [{ value: "proxy", label: "Token (remote ACP proxy)" }],
        },
      }),
    ),
    proxyUrl: TrimmedString.pipe(
      Schema.withDecodingDefault(Effect.succeed("")),
      Schema.annotateKey({
        title: "Proxy address",
        description: "host:port of the ACP proxy, or a full ws:// URL.",
        providerSettingsForm: { placeholder: "192.168.1.8:8765", clearWhenEmpty: "omit" },
      }),
    ),
    proxyToken: SettingsSecretValue.pipe(
      secretSetting,
      Schema.withDecodingDefault(Effect.succeed("")),
      Schema.annotateKey({
        title: "Access token",
        description: "Stored separately on the host.",
        providerSettingsForm: { control: "password", placeholder: "Token", clearWhenEmpty: "omit" },
      }),
    ),
    proxyAgent: TrimmedString.pipe(
      Schema.withDecodingDefault(Effect.succeed("")),
      Schema.annotateKey({
        title: "Agent name",
        description: "Agent on the proxy. Leave blank for the proxy default.",
        providerSettingsForm: { placeholder: "Default", clearWhenEmpty: "omit" },
      }),
    ),
    enabled: Schema.Boolean.pipe(
      Schema.withDecodingDefault(Effect.succeed(true)),
      Schema.annotateKey({ providerSettingsForm: { hidden: true } }),
    ),
    agentId: TrimmedString.pipe(
      Schema.withDecodingDefault(Effect.succeed("")),
      Schema.annotateKey({
        title: "Registry agent ID",
        providerSettingsForm: { hidden: true },
      }),
    ),
    commandPath: TrimmedString.pipe(
      Schema.withDecodingDefault(Effect.succeed("")),
      Schema.annotateKey({
        title: "Executable override",
        providerSettingsForm: { hidden: true },
      }),
    ),
    commandArgs: Schema.Array(Schema.String).pipe(
      Schema.withDecodingDefault(Effect.succeed([])),
      Schema.annotateKey({ providerSettingsForm: { hidden: true } }),
    ),
    authMethodId: TrimmedString.pipe(
      Schema.withDecodingDefault(Effect.succeed("")),
      Schema.annotateKey({
        title: "Authentication method",
        description:
          "Optional ACP authentication method ID. By default, the first agent-managed method is selected.",
        providerSettingsForm: { placeholder: "auto", clearWhenEmpty: "omit" },
      }),
    ),
    distribution: AcpRegistryDistributionPreference.pipe(
      Schema.withDecodingDefault(Effect.succeed("auto")),
      Schema.annotateKey({ providerSettingsForm: { hidden: true } }),
    ),
    customModels: Schema.Array(CustomModelSetting).pipe(
      Schema.withDecodingDefault(Effect.succeed([])),
      Schema.annotateKey({ providerSettingsForm: { hidden: true } }),
    ),
  },
  {
    order: ["source", "proxyUrl", "proxyToken", "proxyAgent", "authMethodId"],
  },
);
export type AcpRegistrySettings = typeof AcpRegistrySettings.Type;
