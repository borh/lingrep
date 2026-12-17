declare module "*.json" {
  const entries: Readonly<Record<string, string>>;
  export default entries;
}
