# The top bar says which other surface is waiting on you

Date: 2026-11-29. Status: accepted by the user on 2026-11-29 ("do it").

## The problem

When another surface replies or asks for an approval, the page shows only a dot on the surface
switcher. It does not say which surface, or whether it is blocked on an approval or has just
replied; you have to open the dropdown to find out.

## The decision

Next to the switcher, the top bar shows a short alert naming the surfaces that are waiting on you:

- one waiting: `alpha needs your approval`, or `alpha replied`;
- several: `2 waiting: alpha (approval), notes (replied)`, approvals first, then by name;
- none: nothing is shown.

Clicking it goes to that surface when exactly one is waiting and it has an address; otherwise it
opens the switcher dropdown. The current surface is never listed. The dot stays.

It uses the surface list the page already polls (`/api/surfaces`: `name`, `state`, `url`,
`current`). No server change.

## Not in scope

- System notifications when the window is not in front.
- Alerts for runs finishing or failing in another surface.
