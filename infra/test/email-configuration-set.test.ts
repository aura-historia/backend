import * as cdk from "aws-cdk-lib";
import { Template } from "aws-cdk-lib/assertions";
import * as fs from "node:fs";
import * as path from "node:path";
import { createApplicationStacks } from "../src/application-stack";
import { stageConfig, STAGES } from "../src/config";

function sourceContents(directory: string): string[] {
  return fs.readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const entryPath = path.join(directory, entry.name);
    return entry.isDirectory() ? sourceContents(entryPath) : [fs.readFileSync(entryPath, "utf8")];
  });
}

test("infrastructure source does not refer to the legacy shared configuration set", () => {
  expect(sourceContents(path.join(__dirname, "../src")).join("\n")).not.toContain("my-first");
});

describe.each(STAGES)("%s managed SES configuration set", (stage) => {
  const stacks = createApplicationStacks(new cdk.App({ analyticsReporting: false }), { stage });
  const identity = Template.fromStack(stacks.identity);
  const [[setId, set]] = Object.entries(identity.findResources("AWS::SES::ConfigurationSet"));
  const [[destinationId, destination]] = Object.entries(
    identity.findResources("AWS::SES::ConfigurationSetEventDestination"),
  );
  const setRef = { Ref: setId };

  test("owns exactly one native retained set in identity and leaves the shared identity unmanaged", () => {
    const config = stageConfig(stage);
    expect(config.emailSending.configurationSet).toBe(`aura-historia-${stage}-email`);
    expect(config.cognitoEmail?.configurationSet).toBe(config.emailSending.configurationSet);
    identity.resourceCountIs("AWS::SES::ConfigurationSet", 1);
    identity.resourceCountIs("AWS::SES::ConfigurationSetEventDestination", 1);
    expect(set.Properties).toEqual({
      Name: `aura-historia-${stage}-email`,
      ReputationOptions: { ReputationMetricsEnabled: true },
      SuppressionOptions: expect.anything(),
    });
    expect(set.DeletionPolicy).toBe("Retain");
    expect(set.UpdateReplacePolicy).toBe("Retain");

    for (const stack of Object.values(stacks)) {
      if (!stack) continue;
      const template = Template.fromStack(stack);
      const resources = Object.values(template.toJSON().Resources) as Array<{ Type: string; Properties?: unknown }>;
      const sesResources = resources.filter((resource) => resource.Type.startsWith("AWS::SES::"));
      expect(sesResources).toHaveLength(stack === stacks.identity ? 2 : 0);
      for (const resource of resources.filter((candidate) => candidate.Type.startsWith("Custom::"))) {
        expect(JSON.stringify(resource)).not.toMatch(/ses:|configuration.?set|email.?identity/i);
      }
      expect(JSON.stringify(template.toJSON())).not.toContain("my-first");
    }
  });

  test("suppresses bounced and complaining addresses and drops sends SES rates unlikely to deliver", () => {
    expect(set.Properties.SuppressionOptions).toEqual({
      SuppressedReasons: ["BOUNCE", "COMPLAINT"],
      ValidationOptions: {
        ConditionThreshold: {
          ConditionThresholdEnabled: "ENABLED",
          OverallConfidenceThreshold: { ConfidenceVerdictThreshold: "MEDIUM" },
        },
      },
    });
  });

  test("publishes only the existing event types as CloudWatch metrics with a stage message-tag default", () => {
    expect(destination.Properties).toEqual({
      ConfigurationSetName: setRef,
      EventDestination: {
        Enabled: true,
        MatchingEventTypes: [
          "send", "delivery", "bounce", "complaint", "deliveryDelay", "renderingFailure",
          "open", "click", "subscription",
        ],
        CloudWatchDestination: {
          DimensionConfigurations: [{
            DimensionName: "stage",
            DimensionValueSource: "messageTag",
            DefaultDimensionValue: stage,
          }],
        },
      },
    });
  });

  test("Cognito consumes the managed reference after metrics without changing permanent identity resources", () => {
    const [[poolId, pool]] = Object.entries(identity.findResources("AWS::Cognito::UserPool"));
    expect(poolId).toBe("IdentityPrimaryUserPool6ED02BC6");
    expect(Object.keys(identity.findResources("AWS::Cognito::UserPoolClient")))
      .toEqual(["IdentityPrimaryUserPoolPrimaryUserPoolClientPublic80694516"]);
    expect(Object.keys(identity.findResources("AWS::Cognito::UserPoolDomain"))).toEqual([
      "IdentityPrimaryUserPoolPrimaryUserPoolDomainC98AD955",
      "IdentityPrimaryUserPoolPrimaryUserPoolCustomDomainCB5E75CB",
    ]);
    expect(Object.keys(identity.findResources("AWS::Cognito::UserPoolIdentityProvider")))
      .toEqual(["IdentityGoogleIdentityProviderB503749B", "IdentityFacebookIdentityProviderD75F6B2A"]);
    expect(pool.Properties.Schema).toEqual([
      { Name: "email", Required: true, Mutable: true },
      { Name: "given_name", Required: false, Mutable: true },
      { Name: "family_name", Required: false, Mutable: true },
      { Name: "locale", Required: false, Mutable: true },
      { Name: "marketing_consent", AttributeDataType: "String", Mutable: false },
    ]);
    expect(pool.Properties.EmailConfiguration).toEqual({
      ConfigurationSet: setRef,
      EmailSendingAccount: "DEVELOPER",
      From: "Aura Historia <auth@notify.aura-historia.com>",
      ReplyToEmailAddress: "contact@aura-historia.com",
      SourceArn: {
        "Fn::Sub": ["arn:aws:ses:${AWS::Region}:${AWS::AccountId}:identity/${IdentityDomain}", {
          IdentityDomain: "notify.aura-historia.com",
        }],
      },
    });
    expect(pool.DependsOn).toContain(destinationId);
  });
});
