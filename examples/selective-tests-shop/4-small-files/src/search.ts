import { slugify } from "./slug";
export function matches(q: string, name: string) { return slugify(name).includes(slugify(q)); }
