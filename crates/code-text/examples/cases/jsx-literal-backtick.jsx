export function CommandHelp({ hint }) {
  return (
    <p>
      A backtick (`) starts an inline command.
      <strong>{hint}</strong>
    </p>
  );
}
export const helpVersion = 2;
