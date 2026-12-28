import type { MovieCredit } from './api.generated';

/** One person's credits of one kind. Namesakes stay apart: only the provider's person ID joins them. */
export type CreditedPerson = { person: MovieCredit; roles: { id: number; name: string; department: string | null }[] };

/** People in billing order; several characters or jobs of one person become one entry. */
export function creditedPeople(credits: readonly MovieCredit[], kind: MovieCredit['type']): CreditedPerson[] {
  const people = new Map<number, CreditedPerson>();
  for (const credit of credits) {
    if (credit.type !== kind) continue;
    const entry = people.get(credit.person_tmdb_id) ?? { person: credit, roles: [] };
    // Any of the credits may be the one that carries the headshot.
    if (!entry.person.headshot && credit.headshot) entry.person = { ...entry.person, headshot: credit.headshot };
    entry.roles.push({
      id: credit.id,
      name: kind === 'cast' ? credit.character || 'Character not recorded' : credit.job || 'Job not recorded',
      department: kind === 'crew' ? credit.department : null,
    });
    people.set(credit.person_tmdb_id, entry);
  }
  return [...people.values()];
}

export const TOP_CAST = 10;
const LEAD_JOBS = new Set(['Director', 'Co-Director', 'Writer', 'Screenplay', 'Story', 'Author', 'Novel', 'Teleplay']);

/** The first screen of credits: top-billed cast, or the director and writers. */
export function leadingPeople(people: readonly CreditedPerson[], kind: MovieCredit['type']): CreditedPerson[] {
  return kind === 'cast' ? people.slice(0, TOP_CAST) : people.filter(entry => entry.roles.some(role => LEAD_JOBS.has(role.name)));
}
