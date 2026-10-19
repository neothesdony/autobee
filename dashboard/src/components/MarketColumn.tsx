import type { CardDef } from "../cards";
import { ago, duration, num, price } from "../format";
import type { Snapshot } from "../useFeed";
import { Card, CardHead, Chip, Empty, Rows } from "./ui";

export const marketCards: CardDef[] = [
  { id: "market.marks", title: "Market marks", render: ({ snapshot }) => <MarketCard snapshot={snapshot} /> },
  { id: "market.funding", title: "Funding", render: ({ snapshot }) => <FundingCard snapshot={snapshot} /> },
  { id: "market.news", title: "News desk", render: ({ snapshot }) => <NewsCard snapshot={snapshot} /> },
  {
    id: "market.health",
    title: "Market data",
    render: ({ snapshot, connected }) => <MarketHealthCard snapshot={snapshot} connected={connected} />
  }
];

export function MarketHead() {
  return (
    <div className="col-head">
      <span className="col-mark market" aria-hidden />
      <span className="eyebrow">market</span>
      <span className="col-note">prices, funding, news</span>
    </div>
  );
}

function MarketCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const marks = s?.marks ?? {};
  const funding = s?.funding ?? {};
  const held = new Set((s?.positions ?? []).map((p) => p.symbol));
  const symbols = Array.from(
    new Set([...(s?.watchlist ?? []), ...Object.keys(marks), ...held])
  ).filter(Boolean);

  return (
    <Card className="market-card">
      <CardHead
        eyebrow="market marks"
        value={symbols.length}
        sub={`updated ${ago(s?.market_updated_at)}`}
        tone="teal"
      />
      {symbols.length === 0 ? (
        <Empty>
          <span className="dim">Waiting for the first tick.</span>
        </Empty>
      ) : (
        <div className="market">
          <div className="market-row market-head-row">
            <span className="eyebrow">symbol</span>
            <span className="eyebrow">mark</span>
            <span className="eyebrow">funding</span>
          </div>
          {symbols.map((symbol) => {
            const mark = marks[symbol];
            const rate = funding[symbol];
            return (
              <div className={`market-row ${held.has(symbol) ? "held" : ""}`} key={symbol}>
                <span className="market-symbol">
                  {symbol}
                  {held.has(symbol) ? <span className="held-dot" aria-label="held" /> : null}
                </span>
                <span className="num market-price">{mark === undefined ? "—" : price(mark)}</span>
                <span className="num market-funding dim">
                  {rate === undefined ? "—" : `${(num(rate) * 100).toFixed(4)}%`}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
}

function FundingCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const funding = s?.funding ?? {};
  const held = new Set((s?.positions ?? []).map((p) => p.symbol));
  const symbols = Array.from(
    new Set([...(s?.watchlist ?? []), ...Object.keys(funding), ...held])
  ).filter(Boolean);

  return (
    <Card className="funding-card">
      <CardHead eyebrow="funding" value={symbols.length} sub="current rate" tone="violet" />
      {symbols.length === 0 ? (
        <Empty>
          <span className="dim">No funding prints yet.</span>
        </Empty>
      ) : (
        <div className="funding">
          {symbols.map((symbol) => {
            const rate = funding[symbol] === undefined ? null : num(funding[symbol]);
            const tone = rate === null ? "muted" : rate > 0 ? "gold" : rate < 0 ? "violet" : "muted";
            return (
              <div className="funding-row" key={symbol}>
                <span className="funding-symbol">
                  {symbol}
                  {held.has(symbol) ? <span className="held-dot" aria-label="held" /> : null}
                </span>
                <span className={`num text-${tone}`}>
                  {rate === null ? "—" : `${(rate * 100).toFixed(4)}%`}
                </span>
                <span className="dim funding-bias">
                  {rate === null ? "waiting" : rate > 0 ? "longs pay" : rate < 0 ? "shorts pay" : "flat"}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
}

const escapeRegExp = (value: string) => value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

function NewsCard({ snapshot }: { snapshot: Snapshot | null }) {
  const items = snapshot?.headlines ?? [];
  const symbols = (snapshot?.watchlist ?? [])
    .map((s) => s.replace("USDT", ""))
    .filter(Boolean);
  const aliases: Record<string, string[]> = {
    BTC: ["BTC", "BITCOIN"],
    ETH: ["ETH", "ETHER", "ETHEREUM"],
    SOL: ["SOL", "SOLANA"]
  };
  return (
    <Card className="news-card">
      <CardHead eyebrow="news desk" value={items.length} sub="latest headlines" tone="gold" />
      {items.length === 0 ? (
        <Empty>
          <span className="dim">No headlines in the window.</span>
          <span className="dim">RSS is enabled when `NEWS_RSS_ENABLED=true`.</span>
        </Empty>
      ) : (
        <div className="news">
          {items.map((h, i) => {
            const hits = symbols.filter((sym) =>
              (aliases[sym] ?? [sym]).some((alias) =>
                new RegExp(`\\b${escapeRegExp(alias)}\\b`, "i").test(h.title)
              )
            );
            return (
              <div className="news-item" key={`${h.ts}-${i}`}>
                <div className="news-top">
                  {hits.length ? (
                    hits.map((hit) => (
                      <Chip key={hit} tone="gold">
                        {hit}
                      </Chip>
                    ))
                  ) : (
                    <span className="eyebrow">wire</span>
                  )}
                  <span className="dim num">{ago(h.ts)}</span>
                </div>
                <p>{h.title}</p>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
}

function MarketHealthCard({
  snapshot,
  connected
}: {
  snapshot: Snapshot | null;
  connected: boolean;
}) {
  const s = snapshot;
  const now = Math.floor(Date.now() / 1000);
  const marketAge = s?.market_updated_at ? Math.max(0, now - s.market_updated_at) : null;
  const stale = marketAge !== null && marketAge > 300;
  return (
    <Card className="market-health-card">
      <CardHead
        eyebrow="market data"
        value={marketAge === null ? "—" : duration(marketAge)}
        sub={marketAge === null ? "no data" : stale ? "stale" : "fresh"}
        tone={marketAge === null ? undefined : stale ? "red" : "green"}
      />
      <Rows
        items={[
          ["feed", connected ? "live" : "reconnecting"],
          ["last update", ago(s?.market_updated_at)],
          ["marks", `${Object.keys(s?.marks ?? {}).length}`],
          ["funding", `${Object.keys(s?.funding ?? {}).length}`],
          ["watchlist", `${(s?.watchlist ?? []).length}`],
          ["last cycle", ago(s?.last_cycle_at)]
        ]}
      />
    </Card>
  );
}
