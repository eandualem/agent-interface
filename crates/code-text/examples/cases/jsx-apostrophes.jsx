export function EmptyCart({ onRetry }) {
  return (
    <aside>
      Don't worry. We'll keep these items for you.
      <button onClick={onRetry}>Try again</button>
    </aside>
  );
}
