type Profile = { name: string };

export function Summary() {
  const user = useQuery<Profile>("profile");
  return <Card<Profile> title="Account" value={user.data} />;
}

export const panelId = "summary";
