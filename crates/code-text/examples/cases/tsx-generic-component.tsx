type Row = { id: string; label: string };

export const Rows = <T extends Row,>({ rows }: { rows: T[] }) => (
  <ul>
    {rows.map((row) => <li key={row.id}>{row.label}</li>)}
  </ul>
);
