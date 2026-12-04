"""Exercise the bundled library tint against Spotify landmarks and a renamed shell."""
import base64
import os
import unittest
from pathlib import Path

from playwright.sync_api import sync_playwright


SCRIPT = (Path(__file__).resolve().parents[2] / "windows/host-rs/src/spotify_web_tint.js").read_text()
COLORS = ["#17252d", "#254556", "#f4f4fb", "#70c8ee"]

def painted_pixels(page, points):
    image = base64.b64encode(page.screenshot()).decode("ascii")
    return page.evaluate("""async ({src,points}) => {
        const image=new Image(); image.src=src; await image.decode();
        const canvas=document.createElement('canvas');
        canvas.width=image.width; canvas.height=image.height;
        const ctx=canvas.getContext('2d'); ctx.drawImage(image,0,0);
        return points.map(([x,y]) => Array.from(ctx.getImageData(x,y,1,1).data).slice(0,3));
    }""", {"src":"data:image/png;base64,"+image, "points":points})


class LibraryTintTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pw = sync_playwright().start()
        cls.browser = cls.pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM"))

    @classmethod
    def tearDownClass(cls):
        cls.browser.close()
        cls.pw.stop()

    def test_style_follows_semantics_when_names_change_and_restores_exact_originals(self):
        for host in ("<div id=main><div data-testid=now-playing-bar></div>{}</div>",
                     "<div class=tomorrows-layout>{}<footer><input type=range></footer></div>"):
            with self.subTest(host=host), self.browser.new_page() as page:
                page.route("**/*", lambda route: route.fulfill(body="<style>main{background:#234}nav{background:#123}</style>" +
                           host.format("<nav>Library</nav><main><img alt='Album cover'><button>Play</button></main>"),content_type="text/html"))
                page.goto("https://open.spotify.com/collection/tracks")
                colors = lambda: page.evaluate("['main','nav','button'].map(s=>getComputedStyle(document.querySelector(s)).backgroundColor)")
                initial = colors()
                page.evaluate(SCRIPT, COLORS)
                self.assertEqual(colors(), ["rgb(23, 37, 45)","rgb(37, 69, 86)",initial[2]])
                page.evaluate(SCRIPT,COLORS)
                self.assertEqual(page.locator("#lummix-library-tint").count(),1)
                page.locator("main").evaluate("e=>e.replaceWith(e.cloneNode(true))")
                self.assertEqual(colors()[0],"rgb(23, 37, 45)")
                page.emulate_media(forced_colors="active")
                self.assertNotEqual(colors()[0],"rgb(23, 37, 45)")
                page.emulate_media(forced_colors="none")
                page.evaluate(SCRIPT,None)
                self.assertEqual(colors(),initial)

    def test_playlist_header_sticky_bar_and_tracklist_fade_take_the_album_colors(self):
        # The public playlist paints its overscroll, hero image and opaque tracklist
        # fade on separate elements. Only the last is a child of the playlist.
        fixture = """<style>
          *{box-sizing:border-box}body{margin:0}[data-testid=entity-header]{height:90px}
          #body{height:90px;position:relative;background:#0c110b}
          #fade{position:absolute;inset:0;background:linear-gradient(#13c400,#0b5205)}
          [data-testid=action-bar]{position:relative;height:64px;padding:14px}
          #sticky{background:#198a02}#decoration{background-image:linear-gradient(#3f0,#8f3)}
          button{background:#1ed760}img{width:2px;height:2px}
          </style><nav></nav><aside data-testid=now-playing-bar></aside>
          <header data-testid=topbar><div id=sticky style="--background-base:#198a02"></div><button>Back</button></header>
          <div><div data-testid=overscroll-background style="background-color:#198a02"></div>
            <div><div data-testid=background-image style="background-image:linear-gradient(#800,#208)"></div><div
              id=decoration style="--background-base:#198a02"></div></div></div>
          <main><section data-testid=playlist-page>
            <div id=collection data-testid=entity-header><div id=titleWrap style="background-color:#5945bd">
              <img alt="Playlist cover"><h1>Library fixture</h1></div></div>
            <div id=body><div id=fade style="--background-base:#198a02"></div>
              <div data-testid=action-bar><div data-testid=action-bar-row><button>Play</button></div></div>
              <div role=grid></div></div>
          </section></main>"""
        with self.browser.new_page(viewport={"width":360,"height":300}) as page:
            page.route("**/*",lambda route:route.fulfill(body=fixture,content_type="text/html"))
            page.goto("https://open.spotify.com/collection/tracks")
            def layers():
                return page.evaluate("""() => Object.fromEntries(Object.entries({
                    header:'#collection',titleWrap:'#titleWrap',sticky:'#sticky',fade:'#fade',hero:'#decoration',
                    overscroll:'[data-testid=overscroll-background]',body:'#body',art:'[data-testid=background-image]',
                    cover:'img',button:'[data-testid=action-bar] button'
                }).map(([name,selector]) => {
                    const style=getComputedStyle(document.querySelector(selector));
                    return [name,[style.backgroundColor,style.backgroundImage]];
                }))""")
            def gap_pixel():
                gap=page.locator("[data-testid=action-bar]").bounding_box()
                return painted_pixels(page,[[int(gap["x"]+3),int(gap["y"]+3)]])[0]
            stock=layers()
            original_pixel=gap_pixel()
            self.assertGreater(original_pixel[1],original_pixel[2])
            page.evaluate(SCRIPT,COLORS)
            blue=layers()
            for key in ("header","titleWrap","sticky","hero","fade","overscroll","body"):
                self.assertNotEqual(blue[key],stock[key],key)
            self.assertEqual(blue["sticky"][0],"rgb(37, 69, 86)")
            for key in ("art","cover","button"):
                self.assertEqual(blue[key],stock[key],key)
            page.locator("#collection").evaluate("node=>node.removeAttribute('data-testid')")
            self.assertEqual(layers(),blue)
            page.locator("#collection").evaluate("node=>node.dataset.testid='entity-header'")
            pixel=gap_pixel()
            self.assertGreater(pixel[2],pixel[1])
            page.evaluate(SCRIPT,["#511616","#712824","#ffffff","#fe804b"])
            warm=layers()
            pixel=gap_pixel()
            self.assertGreater(pixel[0],pixel[1])
            for key in ("header","titleWrap","sticky","hero","fade","overscroll","body"):
                self.assertNotEqual(warm[key],blue[key],key)
            page.evaluate(SCRIPT,None)
            self.assertEqual(layers(),stock)
            self.assertEqual(gap_pixel(),original_pixel)

    def test_grid_gutters_recolor_without_changing_the_resize_hit_area_focus_or_scroll(self):
        fixture = """<style>
          *{box-sizing:border-box}body{margin:0}
          #layout{height:220px;display:grid;grid-template-columns:var(--left,70px) 1fr 72px;
            grid-template-rows:28px 1fr 44px;column-gap:8px;background:black}
          #top,#player{grid-column:1/-1}
          #Desktop_LeftSidebar_Id{position:relative;background:black}
          nav,#right{height:100%;background:#121212}
          #handle{position:absolute;width:8px;inset-block:0;right:-8px;cursor:col-resize;touch-action:none}
          #handle:focus-visible{outline:2px solid #ffe088;outline-offset:-2px}
          main{min-height:0;overflow:auto;background:#181818}article{height:900px}
          #player{background:black;padding-top:8px}#player aside{background:#121212;height:100%}
          </style><div id=main><div data-testid=root style="--panel-gap:8px"><div id=layout>
          <header id=top data-testid=global-nav-bar></header>
          <div id=Desktop_LeftSidebar_Id><nav>Library</nav><div id=handle data-testid=LayoutResizer__resize-bar
            role=separator aria-orientation=vertical aria-label="Resize library" tabindex=0></div></div>
          <main><article>Tracks</article></main><aside id=right>Queue</aside>
          <div id=player><aside data-testid=now-playing-bar>Player</aside></div>
          </div></div></div><script>
          const handle=document.getElementById('handle'),layout=document.getElementById('layout');
          let left=70,start=null;
          const width=px=>{left=px;layout.style.setProperty('--left',px+'px')};
          handle.onkeydown=e=>{if(e.key==='ArrowRight')width(left+8)};
          handle.onpointerdown=e=>{start={x:e.clientX,left};handle.setPointerCapture(e.pointerId)};
          handle.onpointermove=e=>{if(start)width(start.left+e.clientX-start.x)};
          handle.onpointerup=()=>{start=null};
          </script>"""
        with self.browser.new_page(viewport={"width":360,"height":220}) as page:
            page.route("**/*",lambda route:route.fulfill(body=fixture,content_type="text/html"))
            page.goto("https://open.spotify.com/collection/tracks")
            handle=page.get_by_role("separator",name="Resize library")
            box=handle.bounding_box()
            points=[[74,70],[284,70],[140,180]]
            self.assertEqual(painted_pixels(page,points),[[0,0,0]]*3)
            page.evaluate(SCRIPT,COLORS)
            self.assertEqual(painted_pixels(page,points),[[41,70,84]]*3)
            self.assertEqual(handle.bounding_box(),box)
            self.assertEqual(handle.evaluate("e=>getComputedStyle(e).cursor"),"col-resize")
            self.assertTrue(handle.evaluate("e=>document.elementFromPoint(74,70)===e"))
            page.keyboard.press("Tab")
            self.assertTrue(handle.evaluate("e=>document.activeElement===e && getComputedStyle(e).outlineWidth==='2px'"))
            page.keyboard.press("ArrowRight")
            self.assertEqual(handle.bounding_box()["x"],box["x"]+8)
            x=handle.bounding_box()["x"]+4
            page.mouse.move(x,70)
            page.mouse.down()
            page.mouse.move(x+16,70)
            page.mouse.up()
            self.assertEqual(handle.bounding_box()["x"],box["x"]+24)
            page.locator("main").hover()
            page.mouse.wheel(0,80)
            page.wait_for_function("document.querySelector('main').scrollTop>0")
            page.mouse.move(200,10)
            page.evaluate(SCRIPT,None)
            self.assertEqual(painted_pixels(page,[[98,70],points[1],points[2]]),[[0,0,0]]*3)

    def test_clipped_corner_fills_and_now_playing_shadow_keep_the_native_curves(self):
        # The two left corners are painted by clipped siblings. The two right
        # corners are painted by the Now Playing root's 8px outer box shadow.
        fixture = """<style>
          *{box-sizing:border-box}body{margin:0}
          #layout{display:grid;grid-template-columns:1fr 90px;column-gap:8px;grid-template-rows:26px 110px 20px;background:black}
          header,footer{grid-column:1/-1}main{border-radius:8px;overflow:auto}
          #right{position:relative}#paneWrap,aside,[data-npv-root]{height:100%}
          #caps{position:absolute;inset:0 auto 0 -16px;width:24px;z-index:2;pointer-events:none}
          #caps>div{position:absolute;width:8px;height:8px;background:black;
            clip-path:path("M8 8V0H0C4.41828 0 8 3.58173 8 8Z")}
          #caps>:first-child{left:0;top:0}#caps>:nth-child(2){right:0;top:0;transform:scaleX(-1)}
          #caps>:nth-child(3){left:8px;inset-block:0;height:auto;clip-path:none}
          #caps>:nth-child(4){left:0;bottom:0;transform:scaleY(-1)}
          #caps>:last-child{right:0;bottom:0;transform:scale(-1)}
          aside{overflow:hidden}[data-npv-root]{position:relative;background:#755c4b}
          [data-npv-root]::after{content:'';position:absolute;inset:0;border-radius:8px;box-shadow:0 0 0 8px #000;pointer-events:none}
          #art{width:22px;height:22px;position:absolute;inset:18px auto auto 15px;border-radius:4px;background:#85213b}
          </style><div id=main><div data-testid=root><div id=layout>
            <header data-testid=global-nav-bar><nav>Library</nav></header><main>Collection</main><div id=right>
              <div id=caps><div></div><div></div><div></div><div></div><div></div></div>
              <div id=paneWrap><aside id=Desktop_PanelContainer_Id><div data-npv-root=true><div id=art></div></div></aside></div></div>
            <footer data-testid=now-playing-bar>Player</footer>
          </div></div></div>"""
        with self.browser.new_page(viewport={"width":290,"height":160}) as page:
            page.route("**/*",lambda route:route.fulfill(body=fixture,content_type="text/html"))
            page.goto("https://open.spotify.com/collection/tracks")
            rect=page.locator("#right").bounding_box()
            x,y,w,h=(int(rect[key]) for key in ("x","y","width","height"))
            locations=[[x-4,y+32],[x,y],[x+w-1,y],[x,y+h-1],[x+w-1,y+h-1],
                       [x+2,y+2],[x+12,y+8],[x+22,y+27]]
            def shape():
                return page.evaluate("""() => {
                    const cap=document.querySelector('#caps > :nth-child(2)'), mask=getComputedStyle(cap);
                    const ring=getComputedStyle(document.querySelector('[data-npv-root]'),'::after');
                    return [mask.clipPath,mask.transform,mask.pointerEvents,cap.getBoundingClientRect().width,
                        ring.borderRadius,ring.boxShadow.match(/-?[0-9.]+px/g),ring.pointerEvents];
                }""")
            geometry=shape()
            self.assertTrue(geometry[0].startswith("path("))
            self.assertEqual(geometry[4:],["8px",["0px","0px","0px","8px"],"none"])
            stock=painted_pixels(page,locations)
            self.assertEqual(stock[:5],[[0,0,0]]*5)
            page.evaluate(SCRIPT,COLORS)
            tinted=painted_pixels(page,locations)
            self.assertEqual(tinted[:5],[[41,70,84]]*5)
            self.assertNotEqual(tinted[5],tinted[1])  # The antialiased curve remains visible.
            self.assertEqual(tinted[6:],stock[6:])   # Panel and artwork interiors keep their fill.
            self.assertEqual(shape(),geometry)
            # Spotify replaces the pane on client-side navigation. The other
            # placement puts the clipped strip immediately after the panel.
            page.evaluate("""() => {history.pushState({},'', '/user/example');
                const right=document.querySelector('#right'), replacement=right.cloneNode(true);
                replacement.append(replacement.querySelector('#caps'));right.replaceWith(replacement);}""")
            self.assertEqual(painted_pixels(page,locations),tinted)
            self.assertEqual(shape(),geometry)
            page.evaluate(SCRIPT,None)
            self.assertEqual(painted_pixels(page,locations),stock)
            self.assertEqual(shape(),geometry)

    def test_account_and_foreign_pages_keep_original_colors(self):
        for url in ("https://open.spotify.com/login","https://accounts.spotify.com/","https://example.org/"):
            with self.subTest(url=url),self.browser.new_page() as page:
                page.route("**/*",lambda route:route.fulfill(body="<div data-testid=now-playing-bar></div><main><form><input type=password></form></main>",content_type="text/html"))
                page.goto(url)
                page.evaluate(SCRIPT,COLORS)
                self.assertEqual(page.locator("#lummix-library-tint").count(),0)
