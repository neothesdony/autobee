import { BookColumn } from "./components/BookColumn";
import { Header } from "./components/Header";
import { MindColumn } from "./components/MindColumn";
import { OpsColumn } from "./components/OpsColumn";
import { ago } from "./format";
import { useFeed } from "./useFeed";

export default function App() {
  const { snapshot, events, connected } = useFeed();

  return (
    <div className="app">
      <div className="ambient" aria-hidden />
      <Header snapshot={snapshot} connected={connected} />
      <main className="board">
        <BookColumn snapshot={snapshot} />
        <MindColumn snapshot={snapshot} events={events} />
        <OpsColumn snapshot={snapshot} connected={connected} />
      </main>
      <footer className="foot">
        <span className="gold">paper by default</span>
        <span className="dim">live needs four acks</span>
        <span className="dim">process over PnL</span>
        <span className="dim num foot-right">last cycle {ago(snapshot?.last_cycle_at)}</span>
      </footer>
    </div>
  );
}
