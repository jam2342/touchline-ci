# Simulated cases

The examples are fictional. They use real clubs' codes for testing and make no claim about any club or proceeding. Careers start without cases unless you pass `--case-file`.

From the repository root, after building the release CLI, try a points deduction in a temporary career.

```sh
cli=target/release/sim-cli
dir=$(mktemp -d)
save="$dir/career.sqlite"
"$cli" new --pack premier-league --club ARS --out "$save" \
  --case-file data/examples/simulated-points-case.json
for day in 09 10 11 12; do
  "$cli" advance "$save" --until "2026-09-${day}T09:00:00+01:00"
  "$cli" cases "$save"
  "$cli" table "$save"
done
```

The finding on 9 September leaves the club on nine points. The order takes it to −1. Filing an appeal leaves it there. The stay restores the nine points. On 12 October the revised order deducts six from the points earned by then.

To try a registration ban, start another career with `--contracts --case-file data/examples/simulated-registration-ban.json`. On 10 and 11 September the club cannot sign senior players or renew deals. The stay on 12 September lifts both restrictions. The decision on 29 September restores them until the original expiry on 10 October at 09:00 London time. Offers are checked again when the player answers.

## A case that runs into a second season

`simulated-two-season-case.json` has three cases for a whole-country career:

```sh
save="$dir/two-seasons.sqlite"
"$cli" new --pack england --club ARS --finance --budgets enforce --transfers \
  --no-sackings --out "$save" --case-file data/examples/simulated-two-season-case.json
"$cli" play "$save"      # to the end of 2026/27
"$cli" cases "$save"
"$cli" table "$save"
"$cli" advance "$save"   # start 2027/28
"$cli" play "$save"
"$cli" cases "$save"
"$cli" table "$save"
```

- **Arsenal's eight points** are stayed in March, so the 2026/27 table finishes without them. In August the appeal cuts them to five, and those come off 2027/28.
- **Chelsea's ban** starts in January 2027 and lasts 390 days, through the whole summer window, to February 2028. Its own graduates still join on 1 July, and its players out on loan still come home then. A free agent comes only if it is short of a side.
- **Norwich's six points** are ordered in April and named for 2027/28. They come off whatever division it is in by then.

The [rules](../../planning/rules/cases.md) behind this have their sources.

## Writing a scenario

Supply a JSON array. Each case needs a distinct positive integer `id`, a league `club` code and a list of `events` in strictly increasing time order. Use whole-second RFC 3339 timestamps with a time zone. Decisions can fall in any season from the career's start on, and any club in the world will do, whatever its division. The save holds the full schedule. The CLI reveals each decision when it takes effect.

- Start with `"dismissed"` to close the case or `"upheld"` followed by one order.
- Use `{"deduct":10}`, `{"deduct_next":6}` for the season after the one it is ordered in, or `{"registration_ban":{"days":30,"renewals":true}}`. Amounts must be positive. Set `renewals` to false to cover only new signings. Each day lasts 24 hours, and a ban may last up to 65,535 of them.
- Points come off the table that is still open. After the club's last league kickoff of a season (the kickoff itself included) they come off the next one. Nothing goes back on a finished table: an order cut later gives back nothing, and one raised later takes only the rest.
- You can end at the order or add `"appeal"` within 14 days, optionally followed by `"stay"`. Supply an outcome for every appeal.
- Use `"affirm"` to keep the order, `"vacate"` to remove it, or `"remit"` to start again with a fresh finding. For points only, `{"vary":6}` replaces the original deduction. Separate cases apply independently.

## Appealing an order yourself

If a scenario ends at an order on your club, you have 14 days to appeal it:

```sh
"$cli" cases "$save"                      # shows the order and your deadline
"$cli" appeal "$save" --case 1 --stay     # leave out --stay to appeal alone
"$cli" appeal "$save" --case 1 --withdraw # drop it, and the order stands
```

Filing changes nothing by itself. The order stands unless the tribunal grants a stay, which it does about one time in ten for points and four in ten for a registration ban. The decision takes 21 to 120 days, usually about 55, and may come next season. If your points are coming off this season's table and there are 21 days left, it comes at least a day before your last league match.

| Outcome | Points | Registration ban |
| --- | --- | --- |
| Affirmed | 60% | 80% |
| Varied (you keep 20% to 60% of the points back) | 25% | not possible |
| New hearing (found against you again 70% of the time) | 10% | 13% |
| Set aside | 5% | 7% |

These rates come from the [cases design](../../planning/design-eras-ratings-cases.md) and are guesses, not measurements. The outcome is fixed when you file, so reloading does not change it, and an appeal never makes the order worse. If you leave, the club keeps its appeal and only its next manager can withdraw it. A scenario that already contains an appeal is out of your hands.

Squad-cost orders under `--cost-rules` have their own procedure: `sim-cli finance challenge`.
