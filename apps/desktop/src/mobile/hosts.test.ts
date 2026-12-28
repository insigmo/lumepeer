import { render } from 'lit-html';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { rememberThumbnail, thumbnailOf } from '../peer-thumbnails';
import { hostList, Hosts } from './hosts';

let hosts: Hosts;

function enter(id: string, code = `code-${id}`): void {
  hosts.dialed(id, code);
  hosts.entered();
}

beforeEach(() => {
  localStorage.clear();
  hosts = new Hosts(localStorage);
});

describe('the computers a phone knows', () => {
  it('are those that let it in, the last one first', () => {
    enter('a');
    enter('b');
    hosts.dialed('c', 'code-c');
    expect(hosts.list().map(({ id }) => id)).toEqual(['b', 'a']);
    enter('a');
    expect(hosts.list().map(({ id }) => id)).toEqual(['a', 'b']);
  });

  it('keep their name, whether it comes before the door opens or after', () => {
    hosts.dialed('a', 'code-a');
    hosts.named('Office', 'windows');
    expect(hosts.list()).toEqual([]);
    hosts.entered();
    enter('b');
    hosts.named('Mac', 'macos');
    expect(hosts.list().map(({ name, os }) => [name, os])).toEqual([
      ['Mac', 'macos'],
      ['Office', 'windows'],
    ]);
    // The next time it is known before the computer says it again.
    enter('a');
    expect(hosts.list()[0]?.name).toBe('Office');
  });

  it('are there once, with the invite that worked last', () => {
    enter('a', 'old');
    enter('a', 'new');
    expect(hosts.list().map(({ code }) => code)).toEqual(['new']);
  });

  it('go with their picture, the longest unused ones by themselves', () => {
    enter('a');
    rememberThumbnail('a', 'data:image/jpeg;base64,AA');
    hosts.remove('a');
    expect(hosts.list()).toEqual([]);
    expect(thumbnailOf('a')).toBeNull();
    for (let i = 0; i < 40; i += 1) {
      enter(`h${i}`);
    }
    expect(hosts.list()).toHaveLength(30);
    expect(hosts.list()[0]?.id).toBe('h39');
  });

  it('are none where the list cannot be read', () => {
    localStorage.setItem('lumepeer.hosts', '{"broken"');
    expect(hosts.list()).toEqual([]);
    localStorage.setItem('lumepeer.hosts', '[null, {"id": 1}]');
    expect(hosts.list()).toEqual([]);
  });
});

describe('the list', () => {
  const act = { connect: vi.fn(), remove: vi.fn(), ask: vi.fn() };
  const show = (asked: string | null) =>
    render(hostList(hosts.list(), asked, 'en', act), document.body);
  const press = (id: string) =>
    document.querySelector<HTMLElement>(`[data-testid="mobile-${id}"]`)!.click();

  beforeEach(() => {
    vi.clearAllMocks();
    hosts.dialed('a', 'code-a');
    hosts.named('Office', 'windows');
    hosts.entered();
  });

  it('connects at a tap and names the computer', () => {
    show(null);
    expect(document.body.textContent).toContain('Office');
    press('host');
    expect(act.connect).toHaveBeenCalledWith(expect.objectContaining({ code: 'code-a' }));
  });

  it('removes a computer only after a question', () => {
    show(null);
    press('host-remove');
    expect(act.ask).toHaveBeenCalledWith(expect.objectContaining({ id: 'a' }));
    expect(act.remove).not.toHaveBeenCalled();
    show('a');
    expect(document.querySelector('[data-testid="mobile-host"]')).toBeNull();
    press('host-remove-yes');
    expect(act.remove).toHaveBeenCalledWith(expect.objectContaining({ id: 'a' }));
  });
});
