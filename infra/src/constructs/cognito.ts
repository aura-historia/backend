import * as cdk from "aws-cdk-lib";
import * as acm from "aws-cdk-lib/aws-certificatemanager";
import * as cognito from "aws-cdk-lib/aws-cognito";
import * as lambda from "aws-cdk-lib/aws-lambda";
import type * as ses from "aws-cdk-lib/aws-ses";
import * as fs from "node:fs";
import * as path from "node:path";
import { Construct } from "constructs";
import { ssmValue, type CognitoIdentityProviderConfig, type StageConfig } from "../config";
import { credentialSecrets, credentialValue } from "../credentials";

export interface IdentityProps {
  readonly config: StageConfig;
  readonly emailConfigurationSet: ses.IConfigurationSet;
  readonly stageName: string;
  readonly postConfirmationTrigger: lambda.IFunction;
  readonly preSignUpTrigger: lambda.IFunction;
}

interface CreatedIdentityProvider {
  readonly resource: Construct;
  readonly clientIdentityProvider: cognito.UserPoolClientIdentityProvider;
}

export class Identity extends Construct {
  readonly userPool: cognito.UserPool;
  readonly publicClient: cognito.UserPoolClient;
  readonly domain: cognito.UserPoolDomain;
  readonly customDomain: cognito.UserPoolDomain | undefined;

  constructor(scope: Construct, id: string, props: IdentityProps) {
    super(scope, id);

    this.userPool = new cognito.UserPool(this, "PrimaryUserPool", {
      userPoolName: `primary-userpool-${props.stageName}`,
      selfSignUpEnabled: true,
      signInAliases: { email: true },
      // Federated source subjects are derived from usernames, so preserve case.
      signInCaseSensitive: true,
      autoVerify: { email: true },
      standardAttributes: {
        email: { required: true, mutable: true },
        givenName: { required: false, mutable: true },
        familyName: { required: false, mutable: true },
        locale: { required: false, mutable: true },
      },
      // Cognito custom attributes are permanent; rollback templates must retain this schema.
      customAttributes: {
        marketing_consent: new cognito.StringAttribute({ mutable: false }),
      },
      passwordPolicy: {
        minLength: 8,
        requireLowercase: true,
        requireDigits: true,
        requireSymbols: true,
        requireUppercase: true,
        tempPasswordValidity: cdk.Duration.days(7),
      },
      userVerification: {
        emailSubject: "Verify your email",
        emailBody: verificationEmailBody(),
      },
      accountRecovery: cognito.AccountRecovery.EMAIL_ONLY,
      deletionProtection: true,
      removalPolicy: props.config.removalPolicy,
    });

    this.configureUserPool(props);

    const identityProviders = createIdentityProviders(this, this.userPool, props.config);

    this.userPool.addTrigger(cognito.UserPoolOperation.POST_CONFIRMATION, props.postConfirmationTrigger);
    // Before every sign-up: refuses an email SES cannot address or at a disposable domain, then runs
    // federated account-collision checks.
    this.userPool.addTrigger(cognito.UserPoolOperation.PRE_SIGN_UP, props.preSignUpTrigger);

    this.publicClient = this.userPool.addClient("PrimaryUserPoolClientPublic", {
      userPoolClientName: `primary-userpool-client-public-${props.stageName}`,
      generateSecret: false,
      preventUserExistenceErrors: true,
      enableTokenRevocation: true,
      accessTokenValidity: cdk.Duration.hours(1),
      idTokenValidity: cdk.Duration.hours(1),
      refreshTokenValidity: cdk.Duration.days(30),
      supportedIdentityProviders: [
        cognito.UserPoolClientIdentityProvider.COGNITO,
        ...identityProviders.map((provider) => provider.clientIdentityProvider),
      ],
      authFlows: {
        userPassword: true,
        userSrp: true,
      },
      oAuth: {
        flows: { authorizationCodeGrant: true },
        scopes: [cognito.OAuthScope.OPENID, cognito.OAuthScope.EMAIL, cognito.OAuthScope.PROFILE],
        callbackUrls: props.config.cognitoCallbackUrls,
        logoutUrls: props.config.cognitoLogoutUrls,
      },
      readAttributes: new cognito.ClientAttributes().withStandardAttributes({
        email: true,
        emailVerified: true,
        givenName: true,
        familyName: true,
        locale: true,
      }),
      // Cognito writes each provider's mapped attributes through this client and fails the
      // federated sign-in if it cannot, so `email` stays writable (docs/infra.md, Cognito triggers).
      writeAttributes: new cognito.ClientAttributes()
        .withStandardAttributes({
          email: true,
          givenName: true,
          familyName: true,
          locale: true,
        })
        .withCustomAttributes("marketing_consent"),
    });
    for (const provider of identityProviders) {
      this.publicClient.node.addDependency(provider.resource);
    }

    this.domain = this.userPool.addDomain("PrimaryUserPoolDomain", {
      cognitoDomain: {
        domainPrefix: `primary-userpool-${props.stageName}`,
      },
    });
    if (props.config.cognitoCustomDomain) {
      this.customDomain = this.userPool.addDomain("PrimaryUserPoolCustomDomain", {
        customDomain: {
          domainName: props.config.cognitoCustomDomain.domainName,
          certificate: acm.Certificate.fromCertificateArn(
            this, "CustomDomainCertificate", props.config.cognitoCustomDomain.certificateArn,
          ),
        },
      });
    }
  }

  private configureUserPool(props: IdentityProps): void {
    const cfnUserPool = this.userPool.node.defaultChild as cognito.CfnUserPool;

    if (props.config.cognitoEmail) {
      cfnUserPool.addPropertyOverride("EmailConfiguration", {
        ConfigurationSet: props.emailConfigurationSet.configurationSetName,
        EmailSendingAccount: "DEVELOPER",
        From: props.config.cognitoEmail.from,
        ReplyToEmailAddress: props.config.cognitoEmail.replyTo,
        SourceArn: cdk.Fn.sub("arn:aws:ses:${AWS::Region}:${AWS::AccountId}:identity/${IdentityDomain}", {
          IdentityDomain: props.config.cognitoEmail.identityDomain,
        }),
      });
    }

    cfnUserPool.addPropertyOverride("UserPoolAddOns", {
      AdvancedSecurityMode: "ENFORCED",
    });
    cfnUserPool.addPropertyOverride("UserPoolTier", "PLUS");
  }
}

function createIdentityProviders(
  scope: Construct,
  userPool: cognito.UserPool,
  config: StageConfig,
): CreatedIdentityProvider[] {
  const secret = credentialSecrets(config.stage).cognitoIdentityProviders;
  return config.cognitoIdentityProviders.map((provider) =>
    createIdentityProvider(scope, userPool, provider, credentialValue(scope, secret, provider.clientSecretField)));
}

function createIdentityProvider(
  scope: Construct,
  userPool: cognito.UserPool,
  provider: CognitoIdentityProviderConfig,
  clientSecret: cdk.SecretValue,
): CreatedIdentityProvider {
  switch (provider.kind) {
    case "google": {
      const resource = new cognito.UserPoolIdentityProviderGoogle(scope, `${provider.providerName}IdentityProvider`, {
        userPool,
        clientId: ssmValue(provider.clientIdParameterName),
        clientSecretValue: clientSecret,
        scopes: [...provider.scopes],
        attributeMapping: {
          email: cognito.ProviderAttribute.GOOGLE_EMAIL,
          emailVerified: cognito.ProviderAttribute.GOOGLE_EMAIL_VERIFIED,
          givenName: cognito.ProviderAttribute.GOOGLE_GIVEN_NAME,
          familyName: cognito.ProviderAttribute.GOOGLE_FAMILY_NAME,
          locale: cognito.ProviderAttribute.other("locale"),
        },
      });

      return {
        resource,
        clientIdentityProvider: cognito.UserPoolClientIdentityProvider.GOOGLE,
      };
    }
    case "facebook": {
      const resource = new cognito.UserPoolIdentityProviderFacebook(
        scope,
        `${provider.providerName}IdentityProvider`,
        {
          userPool,
          clientId: ssmValue(provider.clientIdParameterName),
          clientSecret: clientSecret.unsafeUnwrap(),
          apiVersion: provider.apiVersion,
          scopes: [...provider.scopes],
          attributeMapping: {
            email: cognito.ProviderAttribute.FACEBOOK_EMAIL,
            givenName: cognito.ProviderAttribute.FACEBOOK_FIRST_NAME,
            familyName: cognito.ProviderAttribute.FACEBOOK_LAST_NAME,
          },
        },
      );

      return {
        resource,
        clientIdentityProvider: cognito.UserPoolClientIdentityProvider.FACEBOOK,
      };
    }
  }
}

function verificationEmailBody(): string {
  const fileName = "cognito-verification-email.html";
  const resourcePaths = [
    path.join(__dirname, "..", "resources", fileName),
    // TypeScript's emitted dist tree does not copy src/resources, so fall back to the checked-in asset.
    path.join(__dirname, "..", "..", "..", "src", "resources", fileName),
  ];
  const resourcePath = resourcePaths.find((candidate) => fs.existsSync(candidate));
  if (!resourcePath) {
    throw new Error(`Unable to load Cognito verification email from: ${resourcePaths.join(", ")}`);
  }
  return fs.readFileSync(resourcePath, "utf8");
}
