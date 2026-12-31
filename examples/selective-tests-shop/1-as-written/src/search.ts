import { slugify } from "./index";
export function matches(q: string, name: string) { return slugify(name).includes(slugify(q)); }
