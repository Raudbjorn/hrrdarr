# Seam registry

Stable ids that overlay specs use to attach to the base (process spec, section 15.3). Overlays refer to base entities
only by seam id, so renumbering or splitting slices changes this file and nothing else. Status is `proposed` until
the stage 5 target architecture defines the ports a seam names; slice attach points are checked by
`rrtools check-seams`.

| Seam | Status | Attach points | Added by |
|---|---|---|---|
| SEAM-AI-PROVIDER-PORT | proposed | S5, port:ai-provider | od-overlay |
| SEAM-ASSISTANT-PANEL | proposed | S6 | od-overlay |
| SEAM-DOC-COMPOSE | proposed | S4, S1a | od-overlay |
| SEAM-SKILL-REGISTRY | proposed | S5, port:skill-registry | od-overlay |
| SEAM-CRITIQUE | proposed | S5, S6, S1c | od-overlay |
| SEAM-LINT-CHECKS | proposed | S1a, S2 | od-overlay |
| SEAM-TYPOGRAPHY | proposed | S1b, S2, S6 | od-overlay |
| SEAM-IMAGE-PORT | proposed | S2, port:image-generator, port:storage | od-overlay |
| SEAM-EXPORT | proposed | S3 | od-overlay |
| SEAM-ORIGINALITY | proposed | S1a, S1b, S1c, S2, S5 | od-overlay |
