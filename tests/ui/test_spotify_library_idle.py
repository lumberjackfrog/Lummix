"""Exercise idle detection on an offline page and the shipped Studio's return path."""
from pathlib import Path
import base64
import io
import wave
from playwright.sync_api import expect
from spotify_web_fixture import WebServices, WebStudioCase, host_message, last_placement
from test_studio import choose_settings_category


class LibraryIdleTests(WebStudioCase):
    def test_guest_input_dialogs_and_authentication(self):
        script = (Path(__file__).resolve().parents[2] / 'windows/host-rs/src/spotify_library_idle.js').read_text()
        with self.browser.new_context() as context:
            context.route('**/*', lambda r:r.fulfill(content_type='text/html',body='''
                <header><button data-testid="user-widget-link">Your profile</button></header>
                <input type="search"><button id="done">Done</button><div style="height:1400px"></div>'''))
            page = context.new_page()
            page.goto('https://open.spotify.com/collection/tracks')
            page.clock.install()
            read = lambda epoch: page.evaluate('epoch => ('+script+')(epoch)',epoch)
            self.assertEqual(read(3)[0],3)
            page.clock.fast_forward(65_000)
            self.assertGreaterEqual(read(3)[1],60_000)
            page.mouse.move(120,120)
            self.assertLess(read(3)[1],1000)
            page.mouse.down(); page.clock.fast_forward(65_000)
            self.assertIsNone(read(3))
            page.mouse.up(); self.assertLess(read(3)[1],1000)
            page.locator('input').fill('search'); page.clock.fast_forward(65_000)
            self.assertIsNone(read(3))
            page.locator('#done').click()
            page.evaluate("document.body.insertAdjacentHTML('beforeend','<dialog open>Choose</dialog>')")
            self.assertIsNone(read(3))
            page.locator('dialog').evaluate('d=>d.remove()')
            page.evaluate("document.body.insertAdjacentHTML('beforeend','<button data-testid=login-button>Log in</button>')")
            self.assertIsNone(read(3))
            self.assertFalse(page.evaluate("!!window[Symbol.for('lummix.library.activity')]"))
            page.locator('[data-testid=login-button]').evaluate('b=>b.remove()')
            self.assertLess(read(4)[1],1000)
            wav=io.BytesIO()
            with wave.open(wav,'wb') as out:
                out.setparams((1,2,8000,0,'NONE','not compressed'));out.writeframes(bytes(16_000))
            url='data:audio/wav;base64,'+base64.b64encode(wav.getvalue()).decode('ascii')
            page.evaluate("async url=>{const m=document.createElement('audio');m.muted=true;m.loop=true;m.src=url;document.body.append(m);await m.play()}",url)
            self.assertIsNone(read(4))
            self.assertIsNone(read(0))
            self.assertFalse(page.evaluate("!!window[Symbol.for('lummix.library.activity')]"))

    def test_studio_parks_retained_library_and_persists_never(self):
        services=WebServices()
        services.preferences['spotifyLibraryReturnSeconds']=30
        with self.launch(services) as (page,frame):
            page.clock.install()
            page.wait_for_function("window.nativeCommands.some(x=>/^spotify-web:idle:\\d+:30$/.test(x))")
            epoch=lambda:page.evaluate("Number(window.nativeCommands.filter(x=>x.startsWith('spotify-web:idle:')).at(-1).split(':')[2])")
            view=frame.locator('#spotify-web-pane')
            last_placement(page,'show:')
            host_message(page,type='spotify-web',state='ready')
            song=dict(type='spotify-web-media',state='ready',title='Song',artist='Artist',playing=True)
            host_message(page,**song)
            idle=lambda token:host_message(page,type='spotify-web-library-idle',epoch=token)
            idle(epoch());expect(view).to_have_attribute('data-view','library')
            page.clock.fast_forward(31_000)
            host_message(page,**(song|{'playing':False}));idle(epoch());expect(view).to_have_attribute('data-view','library')
            host_message(page,**song);idle(epoch()-1);expect(view).to_have_attribute('data-view','library')
            idle(epoch());expect(view).to_have_attribute('data-view','listening');last_placement(page,'park')
            frame.locator('#spotify-web-library').click();last_placement(page,'show:')
            self.assertFalse(page.evaluate("window.nativeCommands.includes('spotify-web:close')"))
            frame.locator('#settings').click();choose_settings_category(frame,'Web player')
            frame.locator('#spotify-web-return').select_option('0')
            expect(frame.locator('#spotify-web-return')).to_have_value('0')
            page.wait_for_function("window.nativeCommands.filter(x=>x.startsWith('spotify-web:idle:')).at(-1).endsWith(':0')")
            frame.get_by_role('button',name='Close settings').click()
            page.clock.fast_forward(310_000);idle(epoch());expect(view).to_have_attribute('data-view','library')
            self.assertEqual(services.preferences['spotifyLibraryReturnSeconds'],0)
