# Better airport models: what was found (2026-12-24)

Desk research; steps 1 and 2 of the plan are built (see there). Sizes, counts and terms are as read that day; "unverified" means the
source could not be opened. Check a licence again before shipping anything under it.

**Pick:** keep generating airports, but from better shapes. Do not stream photoreal tiles.

**The gap then:** each terminal was one outline raised to one height with a flat roof, untextured.
[Inbound](https://inboundair.com/?airport=KSFO) credits Overture and OSM for its geometry and USGS
or NOAA lidar for roofs, not a model pack.

## Sources of shapes

| Source | Covers | Terms | Note |
|---|---|---|---|
| OSM `building:part` | Frankfurt 181 parts, CDG 113, Schiphol 57, SFO 55 (46 with heights), Zurich 52, Heathrow 16, Arlanda 16, Haneda 15, Atlanta 2, Dubai 1, JFK 0 | ODbL, already used | counted within 2 to 2.5 km |
| [USGS 3DEP lidar](https://registry.opendata.aws/usgs-lidar/) | much of the US | public domain | 24 to 120 MB a tile: bake offline |
| [3DBAG](https://docs.3dbag.nl/en/copyright/) | Netherlands | CC BY 4.0 | Schiphol's terminal unconfirmed |
| [PLATEAU](https://www.mlit.go.jp/plateau/site-policy/) | Japan, tiles over Haneda | CC BY 4.0 compatible | terminals unconfirmed |
| [Hong Kong 3D models](https://portal.csdi.gov.hk/csdi-webpage/dataset/landsd_rcd_1671676915450_88604) | Hong Kong | reuse with credit, indemnity clause | glTF |
| [swissBUILDINGS3D](https://www.swisstopo.admin.ch/en/landscape-model-swissbuildings3d-3-0-beta) | Switzerland | reuse with credit | 16 to 120 MB a tile |
| German states' LoD2 | Frankfurt, Munich | unverified | CityGML |

## Ready-made models

- **X-Plane Scenery Gateway**: airport packs are GPL, but hold layouts that point at X-Plane's own
  artwork, which is not included. Useful for gate and vehicle positions only.
- **FlightGear**: real terminals, small files, reported as GPL v2 (unverified), uneven and dated.
- **[Poly Haven](https://polyhaven.com/license)**: CC0 materials (concrete, metal, roofing).
- **Sketchfab**: per model; check each for NonCommercial.

## Photoreal streaming, and why not

- **Google** offers [no Photorealistic 3D Tiles](https://developers.google.com/maps/comms/eea/map-tiles)
  to projects billed in the EEA, and bills
  [per session](https://developers.google.com/maps/billing-and-pricing/pricing) past a free allowance.
- **Cesium ion**'s [free tier](https://cesium.com/platform/cesium-ion/pricing/) is for individuals only.
- **Apple Maps** makes its own (landmarks by artists, Flyover from aerial photos; which of the two its
  terminals are is unverified). Its
  [terms](https://www.apple.com/legal/internet-services/maps/terms-en.html) forbid copying or
  extracting any of it.
- Daylight is baked into such textures, which would undo the night map; phones would pay in memory.

## Plan

1. **Done.** `building:part`, `min_height`, `roof:shape` and `roof:height` from OSM, stacked in place
   of the single block, which stays as the fallback (JFK has no parts). Big flat roofs get rooflights.
2. **Done** but for a level of detail for the distance: scanned materials (`scripts/pbr-textures.py`)
   on roofs, concrete, sheet metal, doors and aprons.
3. A few low-poly vehicles at the gates.
4. An `xtask` that bakes lidar or LoD2 into small roof files, downloaded per airport. SFO, Schiphol.
5. Hand-made landmarks, only if that falls short.
