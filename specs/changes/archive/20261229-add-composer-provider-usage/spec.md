# Change Spec: add-composer-provider-usage

## ADDED Requirements

### Requirement: Provider quota and billing in the composer (CV-21)

The Made chat composer MUST show provider usage for the session's effective billing configuration when applicable data is available. This applies to Codex, Claude Code, Antigravity, Grok Build, and OpenCode, locally and over SSH. Usage MUST be attributed to the provider, account or workspace/project, and model or quota group that apply to the current session. OpenCode MUST follow the effective provider of the current model. A credential being configured or a balance being available is insufficient evidence that it funds the session.

The indicator MUST sit immediately to the right of the context ring, or in the same position relative to the action buttons when the ring is absent. It MUST be icon-only at rest. For windows with a reported remaining percentage, render up to two equal-height vertical tracks with the same stroke thickness and visual height as the context ring. Fill upward in proportion to the remaining quota. When 5-hour and weekly windows both have a reported remaining percentage, show 5 hours on the left and the weekly window on the right. Otherwise, among windows with a reported remaining percentage, show the sole window or the two shortest in ascending order of duration. If durations are unavailable, use provider order for windows of unknown duration, after windows with known durations. The popover MUST list every known applicable window, including any additional or exhausted windows.

When the provider confirms that an exhausted quota window switched this session to paid credits, the popover MUST identify that window. If it has a visible track, its empty track MUST have a blue outline. A visible track for a confirmed exhausted window without a confirmed switch MUST be empty and neutral. When API billing is confirmed as the session's sole billing source, show a blue dollar-sign glyph in place of the tracks, including for metered API billing without a known prepaid balance. If paid usage is confirmed for a subscription session but the triggering window is unknown, state the billing source in the popover and leave any tracks in their ordinary quota colors. If the session has no displayable quota windows but has an applicable balance or confirmed paid usage, use a dollar sign. Use blue only when paid usage is confirmed, and a neutral stroke otherwise.

The indicator MUST have an accessible name and support a tooltip on hover or keyboard focus and a details popover on click or keyboard activation. The popover MUST show the effective provider and plan when known, remaining percentages and renewal times for known quota windows, and the applicable credit or billing source. For a known balance, show the amount and provider-reported unit. Distinguish credits for extra plan usage, API credits, and metered billing. Distinguish credits merely available from billing currently in use, and explain whether automatic fallback is enabled when the provider reports it. An unknown balance MUST be distinguishable from a confirmed zero balance. A verified applicable balance may be shown even when the active billing source is unknown.

At 360 logical px of chat-view width, the composer MUST keep the quota and context controls beside each other in the same action row as Stop and Send when both are present. At that width, the toolbar with attachment, model, and effort controls MUST fit on one row with those actions and indicators. Use shortened selector labels as needed, with their full labels available on demand. All controls MUST remain reachable without overlap or horizontal clipping. The popover MUST fit within the visible chat area at that width. The usage control MUST remain independently operable by pointer and keyboard.

Collection MUST use the session's execution environment and the agent's existing authentication context with a supported source. Collection MUST run without blocking interaction or sending inference requests to estimate quota or balance. When used over SSH, only display metadata MUST cross the usage reporting path. Credentials and raw provider responses MUST stay out of usage events, logs, and saved conversation data. If the effective account, provider, or model scope changes, discard any usage that no longer applies and ignore late responses for the prior scope. On temporary failure or disconnect, a previously verified reading for the same scope MAY remain visible with an explicit stale status in the popover. A passed reset time MUST NOT be treated as restored quota without a fresh reading. If there is no applicable window with a verified remaining percentage, no verified balance, and no confirmed paid billing mode, omit the indicator. A reset time on its own is shown only in a popover opened from another available usage field.

#### Scenario: Included usage and additional windows
- Given an applicable 5-hour, weekly, and monthly quota for a session
- When the composer shows a verified reading
- Then it shows 5 hours on the left and the weekly window on the right, with fill proportional to remaining quota, and the popover includes the monthly window and every reported reset time

#### Scenario: One window
- Given a session with only a monthly quota
- When the reading is shown
- Then it draws one vertical track and the popover identifies the monthly window

#### Scenario: Paid fallback confirmed
- Given an exhausted 5-hour window, a weekly window with quota remaining, and extra usage credits available
- When the provider confirms the session began consuming those credits because the 5-hour limit was reached
- Then only the exhausted 5-hour track gets a blue outline and the popover identifies the credit type and current use
- And before confirmation the 5-hour track stays neutral even though credits are available
- And when paid usage is confirmed without a triggering window, the tracks retain their ordinary quota colors and the popover identifies the credits in use

#### Scenario: Hidden trigger and partial window
- Given 5-hour and weekly tracks are visible and the provider confirms an exhausted monthly window triggered extra credits
- When the user opens details
- Then the popover identifies the monthly window as the trigger, and neither visible track gets a blue outline
- And if the weekly reading subsequently contains only its reset time, the monthly track takes its slot and the weekly reset stays in the popover

#### Scenario: API billing only
- Given a session billed solely through the API
- When its billing state is shown
- Then it shows the blue dollar sign and the popover shows the reported balance and unit, or the metered billing mode if confirmed
- And a missing balance is distinct from a reported zero

#### Scenario: Balance without windows
- Given an applicable credit balance with no displayable quota windows and an unknown active billing source
- When the composer shows the balance indicator
- Then the glyph is a neutral dollar sign and the popover reports the balance without implying that credits are in use

#### Scenario: Compact composer
- Given a 360 logical px chat view with a context reading, provider usage, long selector labels, and a running agent
- When the user types a message so Stop and Send both appear
- Then the attachment, model, effort, indicators, and both action buttons share one row and all controls remain reachable
- And the quota glyph has no text at rest, immediately follows the context ring, and uses the ring’s height and stroke thickness
- And pointer hover and keyboard focus show the tooltip, and click and keyboard activation each open the popover within the visible chat area

#### Scenario: Billing scope changes
- Given a displayed reading for one account or model provider
- When the session changes account, workspace/project, or provider, or switches model within the same account and provider to a distinct quota group, and an earlier request finishes late
- Then the old reading disappears and the late result cannot restore it, whether the new scope has a reading or has no data

#### Scenario: Missing source and expired reading
- Given one session with no supported usage data and another session with a previous reading whose reset passed while refresh failed
- When those sessions are shown
- Then the first has no indicator, and if the previous reading is displayed for the second it is marked stale without showing restored quota

#### Scenario: Nonblocking collection and sanitized output
- Given an integration whose usage response is delayed and includes test markers for credentials and raw response fields
- When the composer refreshes and the user continues using it
- Then editing and actions stay responsive, collection makes no inference requests, and neither marker appears in usage events, logs, saved conversation data, or the SSH usage payload

#### Scenario: Remote isolation and coverage
- Given each supported integration on a verified local setup and on SSH with a different effective account or model configuration
- When the composer displays usage
- Then the available quota or billing mode reflects its own execution environment, supported usage fields and their absence are handled according to this requirement, and the SSH usage payload contains only normalized display metadata
