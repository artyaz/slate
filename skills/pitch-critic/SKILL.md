# Pitch Critic

Pitch Critic compares three anonymized candidates against a brief and pinned canon. It returns a structured critique, deterministic selection, and bounded revision directives. The Contract v1 envelope is `skill.json`; evaluation details live beside it in `evaluations/`.

## Blind review

The runtime removes writer names, profile labels, and identity-bearing metadata before review. Candidates arrive only as `pitch-a`, `pitch-b`, and `pitch-c`. Score each independently before comparing them, and do not try to infer who wrote a pitch.

## Review and score

Score every candidate on the five rubric dimensions from 1 (fails) to 5 (exceptional): clarity, originality, visual storytelling, feasibility, and continuity. Link each material note to an exact beat interval and describe the issue plus a concrete revision. Hard-gate violations include unsupported canon references, canon contradictions, and duration above 300 seconds; reject those candidates before quality scoring.

For explainer shorts, check every factual assertion against the supplied source facts. Flag each unsupported claim with its beat ID, claim ID, claim text, and remediation to cite a source or remove/rephrase the claim.

## Tie-break and director decision

Calculate weighted totals only after hard gates. For an exact total tie, compare scores in the configured precedence order: clarity, originality, visualStorytelling, feasibility, continuity. If every configured score remains tied, select the lexicographically smallest pitch ID. The directorDecision explains the winning pitch (or safe stop), cites specific beats, and names all revision directives and constraints.

## Bounded revisions

Contract v1 has no non-negative integer descriptor, so revision round counts are decimal integer text in the strict input/output descriptors. Interpret `maxRevisionRounds` and `currentRevisionRound` as integers; accept only 0–3 for the maximum and `0 <= current <= max`. If the current round is below the maximum, directives may request one next round. At the limit, never request another revision: return `selected_with_constraints` only if a named fallback passes every hard gate, or `safe_stop_escalate` with concrete failure evidence and an escalation owner.

The companion evaluation reference is `evaluations/rubric.json` and `evaluations/cases.json`. Critique is read-only and has no side effects.
