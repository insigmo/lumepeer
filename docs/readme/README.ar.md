<div dir="rtl">

# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Español](README.es.md) · [Português](README.pt.md) · [日本語](README.ja.md) · [简体中文](README.zh.md) · [Українська](README.uk.md) · [Polski](README.pl.md) · [Türkçe](README.tr.md) · [Italiano](README.it.md) · **العربية**

> ترجمة [النسخة الإنجليزية](../../README.md) بتاريخ 23 ديسمبر 2026. عند أي اختلاف تكون النسخة الإنجليزية هي المرجع.

**حاسوبك الآخر أمامك مباشرة. مجاني ومباشر ويصعب حجبه.**

* **مجاني بالكامل.** لا نسخة مدفوعة، ولا حدود زمنية، ولا حساب.
* **من حاسوب إلى حاسوب مباشرة.** الشاشة والصوت والملفات والمحادثة مشفّرة من طرف إلى طرف، ولا يستطيع أي خادم قراءتها. تساعد الخوادم العامة الحاسوبين على إيجاد بعضهما فقط، أو تمرّر البيانات المشفّرة عندما لا يوجد مسار مباشر.
* **يصعب حجبه.** لا يوجد خادم مركزي يمكن إيقافه. حركة البيانات المباشرة مموّهة، وإذا أُغلق مسار جرّب Lumepeer مسارًا آخر.
* **برامج ترميز حديثة.** AV1، مع H.265 وH.264 العتاديين، لصورة سلسة وواضحة، وOpus لصوت نقي.

![Lumepeer أثناء العمل: الاتصال وفتح مستند وصفحة ورسوم متحركة بمعدل 60 إطارًا في الثانية على سطح المكتب البعيد، ثم الملفات والطرفية والمحادثة](../media/lumepeer-demo.webp)

تسجيل حقيقي، والشرح المكتوب بالروسية. [تنزيل الفيديو](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4) بالجودة الكاملة (1080p، ‏60 إطارًا في الثانية، 6 ميغابايت).

Lumepeer تطبيق بسيط لسطح المكتب البعيد: تتصل بحاسوب آخر وتستخدمه كأنك جالس أمامه.

يتيح لك:

* رؤية شاشة بعيدة والتحكم بها في الوقت الفعلي
* مشاركة الملفات ومحتوى الحافظة
* استخدام الصوت والمحادثة أثناء الجلسة
* العمل مع عدة شاشات وفي وضع ملء الشاشة
* ضبط الجودة تلقائيًا ليبقى الاتصال سريع الاستجابة
* الاتصال بأجهزة موثوقة دون وجود أحد عند الحاسوب البعيد
* الاتصال برابط أو رمز QR بدلًا من رمز طويل
* إيقاظ حاسوب محفوظ نائم عبر حاسوب آخر في شبكته
* البقاء داخل شبكتك أو شبكة VPN الخاصة بك دون الاتصال بأي خادم خارجي
* منح حاسوب بلا شاشة شاشةً افتراضية بحجم شاشتك، حيث يسمح نظامه بذلك

الشخص الجالس أمام الحاسوب البعيد هو من يقرر دائمًا ما يمكن للطرف الآخر الوصول إليه. ويمكن تغيير الأذونات أو سحبها أثناء الجلسة.

يعمل Lumepeer على **Windows وLinux وmacOS**.

## التثبيت

نزّل أحدث إصدار من صفحة [Releases](https://github.com/insigmo/lumepeer/releases/latest).

### Linux

<div dir="ltr">

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

</div>

### Windows

<div dir="ltr">

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

</div>

## سطر الأوامر

يُثبَّت `lumepeer-cli` مع التطبيق ويتواصل مع النسخة قيد التشغيل:

<div dir="ltr">

```sh
# هل يمكن الوصول إلى هذا الحاسوب ومن المتصل به
lumepeer-cli status
# رابط ورمز ورمز QR للاتصال بهذا الحاسوب
lumepeer-cli invite --qr
# الاتصال بحاسوب آخر
lumepeer-cli connect '<الرمز أو الرابط>'
# الحواسيب المحفوظة
lumepeer-cli peers
# إيقاظ حاسوب نائم
lumepeer-cli wake <الاسم>
# إنهاء كل الجلسات
lumepeer-cli stop
```

</div>

أضف `--json` للحصول على مخرجات يمكن لبرنامج قراءتها. السماح لأحد بالدخول والأذونات وكلمات المرور تبقى في النافذة. يشرح [SKILL.md](../../SKILL.md) لوكيل ذكاء اصطناعي كيفية التثبيت والاستخدام، والتفاصيل في [ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md).

على macOS يوجد البرنامج داخل التطبيق؛ وينشئ `install.sh` رابطًا إليه في `/usr/local/bin` أو يعرض الأمر الذي يفعل ذلك.

## البناء من المصدر

<div dir="ltr">

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

</div>

على Windows يحتاج بناء الإصدار أيضًا إلى `ninja` في PATH ‏(`winget install Ninja-build.Ninja`)؛ وبدونه تُترجم libopus دون تحسين ([ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## ادعم المشروع

Lumepeer مجاني للجميع. إذا كان مفيدًا لك فيمكنك دعم تطويره عبر [GitHub Sponsors](https://github.com/sponsors/insigmo) أو [Buy Me a Coffee](https://buymeacoffee.com/insigmo). التبرّع اختياري ولا يفتح أي ميزة.

## الترخيص

برنامج مملوك، وجميع الحقوق محفوظة: انظر [LICENSE](../../LICENSE). يُستخدم التطبيق وفق اتفاقية الترخيص للمستخدم النهائي وتصفه سياسة الخصوصية؛ وكلاهما في [`legal/`](../../legal/) بالإنجليزية والروسية، ويأتيان مع كل مثبِّت وفي شاشة «حول». تُدرج بيانات الأطراف من [`legal/legal.json`](../../legal/legal.json) عند البناء (`ci/render-legal.mjs`، [ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)). تحتفظ مكونات الجهات الخارجية بتراخيصها؛ وتُنشأ الإشعارات لكل بناء وتُعرض في المكان نفسه. وتتضمن نسخة Windows برنامج التشغيل USB Mobile Monitor Virtual Display من Amyuni Technologies.

</div>
