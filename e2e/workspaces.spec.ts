import { mkdirSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

const choose = (page: Page, value: string) => page.locator("#workspace").selectOption(value);

async function create(page: Page, title: string, main: boolean, folder = "") {
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill(title);
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator('[name="cwd"]').fill(folder);
  await dlg.locator("#new-main").setChecked(main);
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue(title);
}
async function addTask(page: Page, title: string) {
  if (!(await page.locator("#tasks").isVisible())) await page.locator("#task-status").click();
  await page.locator("#tasks-view-mine").click();
  await page.locator("#task-add-title").fill(title);
  await page.locator("#task-add-title").press("Enter");
  await expect(page.locator("#tasks-open")).toContainText(title);
}

test("device defaults, linked chats, separate projects, Mine, moves and drafts", async ({ page, browser, baseURL }) => {
  test.skip(process.env.SERVER === "bun", "Rust host workspaces");
  const phone = await browser.newPage({
    baseURL, isMobile: true, hasTouch: true, viewport: { width: 390, height: 844 },
    userAgent: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/125.0 Mobile Safari/537.36",
  });
  await page.goto("/");
  await phone.goto("/");
  await expect(page.locator("#workspace")).toHaveValue("development");
  await expect(phone.locator("#workspace")).toHaveValue("life_admin");
  await expect(phone.locator("#workspace-default")).toHaveAttribute("aria-pressed", "true");
  await phone.screenshot({ path: "/tmp/results/phone-start.png", animations: "disabled" });
  await create(page, "Engineering", true);
  const dev = page.url();
  await addTask(page, "Review builds");
  await page.locator("#input").fill("draft for engineering");
  await expect(phone.locator("#tree")).not.toContainText("Engineering");
  await choose(page, "life_admin");
  await expect(page.locator("#tree")).not.toContainText("Engineering");
  await create(page, "Household", true);
  const home = page.url();
  await addTask(page, "Book appointment");
  await expect(page.locator("#tasks-open")).not.toContainText("Review builds");
  await page.locator("#input").fill("draft for home");
  await page.locator("#btn-new-section").click();
  await page.locator(".sec-input").fill("Appointments");
  await page.locator(".sec-input").press("Enter");
  await expect(phone.locator("#tree")).toContainText("Appointments");
  await expect(page.locator("#workspace-default")).toHaveAttribute("aria-pressed", "false");
  await expect(page.locator("#toasts .toast")).toHaveCount(0, { timeout: 10000 });
  await page.screenshot({ path: "/tmp/results/life-admin.png", animations: "disabled" });
  await choose(page, "development");
  await expect(page.locator("#head-title")).toHaveValue("Engineering");
  await expect(page.locator("#input")).toHaveValue("draft for engineering");
  await expect(page.locator("#tree")).not.toContainText("Appointments");
  await expect(page.locator("#tasks-open")).toContainText("Review builds");
  await expect(page.locator("#tasks-open")).not.toContainText("Book appointment");
  await expect(phone.locator("#workspace")).toHaveValue("life_admin");
  await page.screenshot({ path: "/tmp/results/development.png", animations: "disabled" });
  await page.locator("#btn-palette").click();
  await page.locator("#palette-q").fill("Household");
  await expect(page.locator(".pal-item", {hasText:"Household"})).toHaveCount(0);
  await page.keyboard.press("Escape");
  await choose(page, "life_admin");
  await expect(page.locator("#input")).toHaveValue("draft for home");
  await page.goto("/");
  await expect(page.locator("#head-title")).toHaveValue("Engineering");
  await page.goto(home);
  await expect(page.locator("#workspace")).toHaveValue("life_admin");
  await expect(page.locator("#head-title")).toHaveValue("Household");
  await page.locator("#workspace-default").click();
  await choose(page, "development");
  await page.goto("/");
  await expect(page.locator("#head-title")).toHaveValue("Household");
  await phone.goto(dev);
  await expect(phone.locator("#workspace")).toHaveValue("development");
  await phone.goto("/");
  await expect(phone.locator("#head-title")).toHaveValue("Household");
  await choose(page, "development");
  await page.locator("#workspace-default").click();
  mkdirSync("/tmp/projects/Calendar", { recursive: true });
  await create(page, "Weekly planning", false, "/tmp/projects/Calendar");
  await expect(page.locator("#tree .sec-name",{hasText: "Calendar"})).toBeVisible();
  await expect(phone.locator("#tree")).not.toContainText("Calendar");
  await page.locator(".sec-name",{hasText: "Calendar"}).click({ button: "right" });
  await page.getByRole("menuitem",{ name: "Move to Life Admin" }).click();
  await page.locator("#confirm-ok").click();
  await expect(phone.locator("#tree")).toContainText("Weekly planning");
  await expect(page.locator("#tree")).not.toContainText("Weekly planning");
  await expect(page.locator("#head-title")).toHaveValue("Engineering");
  await expect(phone.locator("#head-title")).toHaveValue("Household");
  await phone.screenshot({ path: "/tmp/results/phone-home.png", animations: "disabled" });
  await phone.locator("#tree [data-id]", { hasText: "Weekly planning" }).tap();
  await expect(phone.locator("#head-title")).toHaveValue("Weekly planning");
  await expect(phone.locator("#sidebar")).toBeHidden();
  await expect(phone.locator("#main")).toHaveCSS("width", "390px");
  await phone.locator("#btn-side-open").tap();
  await choose(phone, "development");
  await phone.locator("#workspace-default").tap();
  await choose(phone, "life_admin");
  await phone.goto("/");
  await expect(phone.locator("#workspace")).toHaveValue("development");
  await expect(page.locator("#head-title")).toHaveValue("Engineering");
  await choose(page, "life_admin");
  await page.locator("#tree [data-id]", { hasText: "Weekly planning" }).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Move to project" }).hover();
  await page.getByRole("menuitem", { name: "Move to Development" }).click();
  await page.locator("#confirm-ok").click();
  await expect(page.locator("#tree")).not.toContainText("Weekly planning");
  await expect(page.locator("#tree")).toContainText("Calendar");
  await expect(phone.locator("#tree")).toContainText("Weekly planning");
  await expect(phone.locator("#tree")).not.toContainText("Calendar");
  await expect(phone.locator("#head-title")).toHaveValue("Engineering");
  await phone.close();
});
