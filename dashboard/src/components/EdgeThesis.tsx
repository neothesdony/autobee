export interface EdgeThesisValue {
  claim: string;
  edgeClass: string;
  evidence: number;
  decay: string;
}

export function EdgeThesis({ thesis }: { thesis: EdgeThesisValue }) {
  return (
    <section className="edge-thesis">
      <div className="edge-label">edge thesis</div>
      <div className="edge-claim">{thesis.claim}</div>
      <div className="edge-meta">
        <span className="tag gold">{thesis.edgeClass}</span>
        <span className="tag">{thesis.evidence} trades cited</span>
        <span className="decay">decay: {thesis.decay}</span>
      </div>
    </section>
  );
}
