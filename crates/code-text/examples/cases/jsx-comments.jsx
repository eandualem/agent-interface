export function Notice({ error }) {
  return (
    <section>
      {/* Shown during retries.
          Keep the action visible. */}
      Open the help page at https://example.test/help
      {error && <strong>{error.message}</strong>}
    </section>
  );
}
