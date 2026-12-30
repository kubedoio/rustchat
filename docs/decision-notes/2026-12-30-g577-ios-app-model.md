# Decision Note: iOS app state model

**Date:** 2026-12-30
**Tracking:** [#577](https://github.com/kubedoio/rustchat/issues/577)
**Risk tier:** elevated

## What was decided

LiteAppModel is a MainActor ObservableObject owning screen and channel/message state, driving SessionController, PkceSessionClient, MessagingSession, and LiteWsSync with a shared FfiSessionMachine and Keychain token provider. SSO uses ephemeral ASWebAuthenticationSession with the mmauth callback scheme, revocation tears down workspace state and bound credentials, and logout surfaces unconfirmed server revocation explicitly.

## Why

Serializing state mutations on MainActor avoids manual locks in SwiftUI bindings while async HTTP methods suspend off the main actor. Keeping the presenter inside the session-owning model retains ASWebAuthenticationSession across the browser round trip and removes the custom URL scheme plist dependency.
