# Proposal: Show Provider Usage in the Composer

## Intent

Let users see how much included usage remains and when a session starts drawing on credits, beside the existing context ring.

## Scope

Add a provider usage indicator to the Made chat composer for Codex, Claude Code, Antigravity, Grok Build, and OpenCode, for both local and SSH sessions. Extend [Chat View](../../../chat-view.md) with a separate requirement alongside CV-06 and CV-20.

## Non-goals

- Native TUI chrome, account management, purchasing credits, changing billing settings, and choosing which funding source the agent uses.
- Reporting balances for unrelated accounts, projects, or providers.

## Approach

Deliver the shared indicator with Codex first. Add a source for each remaining integration and validate its supported billing modes. Treat missing data per field, including setups where the provider exposes the billing mode but omits the balance.

## Decision index

- **Compact controls.** Vertical meters sit immediately to the right of the context ring. The [approved compact mock](mockups/compact.png) illustrates placement and hierarchy. The spec governs stroke thickness and behavior.
- **Blue means confirmed paid usage.** A depleted meter gets a blue outline when it triggers a confirmed switch to credit usage. Using API billing alone gets a blue dollar-sign glyph. Provider-specific credit terminology stays in the popover.
- **Billing scope.** The provider, account or project, and model group determine which windows and balances apply. A stored login or available balance alone cannot establish the current billing source.
- **Coverage.** All five integrations remain delivery targets. A supported CLI setup that lacks a usable source falls back per field. Each integration needs observed positive coverage and an unavailable-state check before the change is complete.
